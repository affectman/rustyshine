//! Systematic erasure coding for Moonlight video and four-packet audio groups.
use std::sync::LazyLock;

// Products are reused for every byte of every subsequent shard. A row fits
// in L1 cache, independently of resolution, frame size or parity percentage.
const fn product(mut x: u8, mut y: u8) -> u8 {
    let mut result = 0;
    while y != 0 {
        if y & 1 != 0 {
            result ^= x
        }
        let high = x >> 7;
        x = (x << 1) ^ (high * 0x1d);
        y >>= 1;
    }
    result
}
struct Field {
    products: Box<[[u8; 256]]>,
    inverse: [u8; 256],
    #[cfg(target_arch = "x86_64")]
    high_nibbles: Box<[[u8; 16]]>,
}
static FIELD: LazyLock<Field> = LazyLock::new(|| {
    let mut rows = vec![[0; 256]; 256].into_boxed_slice();
    let mut inverse = [0; 256];
    for (i, row) in rows.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = product(i as u8, j as u8);
            if *v == 1 {
                inverse[i] = j as u8
            }
        }
    }
    #[cfg(target_arch = "x86_64")]
    let high_nibbles = rows
        .iter()
        .map(|r| std::array::from_fn(|i| r[i << 4]))
        .collect();
    Field {
        #[cfg(target_arch = "x86_64")]
        high_nibbles,
        products: rows,
        inverse,
    }
});
pub fn accumulate(out: &mut [u8], input: &[u8], coefficient: u8) {
    let row = &FIELD.products[coefficient as usize];
    debug_assert_eq!(out.len(), input.len());
    let start = 0;
    #[cfg(target_arch = "x86_64")]
    let start = if is_x86_feature_detected!("ssse3") {
        // SAFETY: the CPU check guards the target feature; the kernel operates on complete
        // 16-byte chunks.
        unsafe { accumulate_ssse3(out, input, row, &FIELD.high_nibbles[coefficient as usize]) }
    } else {
        start
    };
    for (dst, &src) in out[start..].iter_mut().zip(&input[start..]) {
        *dst ^= row[src as usize];
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn accumulate_ssse3(out: &mut [u8], src: &[u8], low: &[u8; 256], high: &[u8; 16]) -> usize {
    use std::arch::x86_64::*;
    // SAFETY: every address below has at least one whole register of accessible bytes.
    unsafe {
        let lower = _mm_loadu_si128(low.as_ptr().cast());
        let upper = _mm_loadu_si128(high.as_ptr().cast());
        let nibble = _mm_set1_epi8(15);
        let (destinations, _) = out.as_chunks_mut::<16>();
        let (sources, _) = src.as_chunks::<16>();
        for (dst, data) in destinations.iter_mut().zip(sources) {
            let bytes = _mm_loadu_si128(data.as_ptr().cast());
            let left = _mm_shuffle_epi8(lower, _mm_and_si128(bytes, nibble));
            let right = _mm_shuffle_epi8(upper, _mm_and_si128(_mm_srli_epi16::<4>(bytes), nibble));
            let previous = _mm_loadu_si128(dst.as_ptr().cast());
            _mm_storeu_si128(
                dst.as_mut_ptr().cast(),
                _mm_xor_si128(previous, _mm_xor_si128(left, right)),
            );
        }
        sources.len().min(destinations.len()) * 16
    }
}

/// One kernel instance per group size, indexed by rows − 1.
macro_rules! kernels {
    ($($kernel:ident)::+) => {
        [
            $($kernel)::+::<1>,
            $($kernel)::+::<2>,
            $($kernel)::+::<3>,
            $($kernel)::+::<4>,
        ]
    };
}

/// Rows of parity computed together. Each data shard is read once per group, and the
/// group's sums stay in registers until they are stored.
const GROUP: usize = 4;

/// The vector instructions a block is encoded with. Tests pick each one available.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Isa {
    Scalar,
    #[cfg(target_arch = "x86_64")]
    Ssse3,
    #[cfg(target_arch = "x86_64")]
    Avx2,
    #[cfg(target_arch = "aarch64")]
    Neon,
}

impl Isa {
    fn detected() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("avx2") {
                return Self::Avx2;
            }
            if is_x86_feature_detected!("ssse3") {
                return Self::Ssse3;
            }
        }
        #[cfg(target_arch = "aarch64")]
        return Self::Neon;
        #[allow(unreachable_code)]
        Self::Scalar
    }
}

/// Encodes the parity shards of a video FEC block. Keeps the multiplication tables of
/// one group of rows between calls, so a frame allocates nothing.
#[derive(Default)]
pub struct Encoder {
    /// For each data shard and each row of the group: products of the coefficient
    /// with the 16 low nibbles, then with the 16 high nibbles.
    tables: Vec<[u8; 32]>,
}

impl Encoder {
    /// `parity[r] = Σ coefficient(r, c) · data[c]` over GF(2⁸). `data` and `parity` hold
    /// whole shards of `stride` bytes back to back; every byte of `parity` is written.
    pub fn encode(
        &mut self,
        data: &[u8],
        parity: &mut [u8],
        stride: usize,
        coefficient: impl Fn(usize, usize) -> u8,
    ) {
        self.encode_with(Isa::detected(), data, parity, stride, coefficient);
    }

    fn encode_with(
        &mut self,
        isa: Isa,
        data: &[u8],
        parity: &mut [u8],
        stride: usize,
        coefficient: impl Fn(usize, usize) -> u8,
    ) {
        assert!(
            stride > 0 && data.len().is_multiple_of(stride) && parity.len().is_multiple_of(stride)
        );
        let columns = data.len() / stride;
        let rows = parity.len() / stride;
        let products = &FIELD.products;
        for first in (0..rows).step_by(GROUP) {
            let n = GROUP.min(rows - first);
            self.tables.clear();
            for column in 0..columns {
                for row in first..first + n {
                    let product = &products[coefficient(row, column) as usize];
                    self.tables.push(std::array::from_fn(|i| {
                        if i < 16 {
                            product[i]
                        } else {
                            product[(i - 16) << 4]
                        }
                    }));
                }
            }
            let block = Block {
                data,
                stride,
                columns,
                tables: &self.tables,
            };
            block.rows(isa, &mut parity[first * stride..(first + n) * stride], n);
        }
    }
}

/// The data shards of a block and the tables of the row group being computed.
#[derive(Clone, Copy)]
struct Block<'a> {
    data: &'a [u8],
    stride: usize,
    columns: usize,
    tables: &'a [[u8; 32]],
}

/// Computes whole vectors of every row of `out` from byte `from` of each shard and
/// returns the first byte it left. Must only run on a CPU with the kernel's features.
type Kernel = unsafe fn(Block<'_>, &mut [u8], usize) -> usize;

impl Block<'_> {
    /// Computes `n` rows of `out` with the widest kernel, then the rest of each shard
    /// with narrower ones.
    fn rows(self, isa: Isa, out: &mut [u8], n: usize) {
        let done = match isa {
            Isa::Scalar => 0,
            #[cfg(target_arch = "x86_64")]
            Isa::Avx2 => {
                // SAFETY: `Isa::Avx2` is only chosen after the CPU reported AVX2 and SSSE3.
                let done = unsafe { self.run(out, n, 0, kernels!(x86::avx2)) };
                // SAFETY: as above; the SSSE3 kernels finish what AVX2 left.
                unsafe { self.run(out, n, done, kernels!(x86::ssse3)) }
            }
            // SAFETY: `Isa::Ssse3` is only chosen after the CPU reported SSSE3.
            #[cfg(target_arch = "x86_64")]
            Isa::Ssse3 => unsafe { self.run(out, n, 0, kernels!(x86::ssse3)) },
            // SAFETY: NEON is part of the aarch64 baseline.
            #[cfg(target_arch = "aarch64")]
            Isa::Neon => unsafe { self.run(out, n, 0, kernels!(neon::dot)) },
        };
        self.scalar(out, n, done);
    }

    /// Runs the kernel instantiated for `n` rows.
    unsafe fn run(self, out: &mut [u8], n: usize, from: usize, kernels: [Kernel; GROUP]) -> usize {
        // SAFETY: the caller vouches for the CPU features of the kernels.
        unsafe { kernels[n - 1](self, out, from) }
    }

    fn scalar(self, out: &mut [u8], n: usize, from: usize) {
        let products = &FIELD.products;
        for (g, row) in out.chunks_exact_mut(self.stride).enumerate() {
            let row = &mut row[from..];
            row.fill(0);
            for column in 0..self.columns {
                // Entry 1 of the low-nibble table is the coefficient itself.
                let product = &products[self.tables[column * n + g][1] as usize];
                let shard = &self.data[column * self.stride..(column + 1) * self.stride];
                for (dst, &src) in row.iter_mut().zip(&shard[from..]) {
                    *dst ^= product[src as usize];
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::Block;
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn avx2<const N: usize>(
        block: Block<'_>,
        out: &mut [u8],
        from: usize,
    ) -> usize {
        let Block {
            data,
            stride,
            columns,
            tables,
        } = block;
        let end = from + (stride - from) / 32 * 32;
        debug_assert!(data.len() >= columns * stride && out.len() >= N * stride);
        debug_assert!(tables.len() >= columns * N);
        // SAFETY: loads and stores stay inside their shard (`offset + 32 <= end <= stride`), and
        // the table index stays below `columns * N`.
        unsafe {
            let nibble = _mm256_set1_epi8(15);
            let mut offset = from;
            while offset < end {
                let mut sums = [_mm256_setzero_si256(); N];
                for column in 0..columns {
                    let bytes =
                        _mm256_loadu_si256(data.as_ptr().add(column * stride + offset).cast());
                    let low = _mm256_and_si256(bytes, nibble);
                    let high = _mm256_and_si256(_mm256_srli_epi16::<4>(bytes), nibble);
                    let table = tables.as_ptr().add(column * N).cast::<__m128i>();
                    for (g, sum) in sums.iter_mut().enumerate() {
                        let lower = _mm256_broadcastsi128_si256(_mm_loadu_si128(table.add(2 * g)));
                        let upper =
                            _mm256_broadcastsi128_si256(_mm_loadu_si128(table.add(2 * g + 1)));
                        *sum = _mm256_xor_si256(
                            *sum,
                            _mm256_xor_si256(
                                _mm256_shuffle_epi8(lower, low),
                                _mm256_shuffle_epi8(upper, high),
                            ),
                        );
                    }
                }
                for (g, sum) in sums.iter().enumerate() {
                    _mm256_storeu_si256(out.as_mut_ptr().add(g * stride + offset).cast(), *sum);
                }
                offset += 32;
            }
        }
        end
    }

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn ssse3<const N: usize>(
        block: Block<'_>,
        out: &mut [u8],
        from: usize,
    ) -> usize {
        let Block {
            data,
            stride,
            columns,
            tables,
        } = block;
        let end = from + (stride - from) / 16 * 16;
        debug_assert!(data.len() >= columns * stride && out.len() >= N * stride);
        debug_assert!(tables.len() >= columns * N);
        // SAFETY: loads and stores stay inside their shard (`offset + 16 <= end <= stride`), and
        // the table index stays below `columns * N`.
        unsafe {
            let nibble = _mm_set1_epi8(15);
            let mut offset = from;
            while offset < end {
                let mut sums = [_mm_setzero_si128(); N];
                for column in 0..columns {
                    let bytes = _mm_loadu_si128(data.as_ptr().add(column * stride + offset).cast());
                    let low = _mm_and_si128(bytes, nibble);
                    let high = _mm_and_si128(_mm_srli_epi16::<4>(bytes), nibble);
                    let table = tables.as_ptr().add(column * N).cast::<__m128i>();
                    for (g, sum) in sums.iter_mut().enumerate() {
                        let lower = _mm_loadu_si128(table.add(2 * g));
                        let upper = _mm_loadu_si128(table.add(2 * g + 1));
                        *sum = _mm_xor_si128(
                            *sum,
                            _mm_xor_si128(
                                _mm_shuffle_epi8(lower, low),
                                _mm_shuffle_epi8(upper, high),
                            ),
                        );
                    }
                }
                for (g, sum) in sums.iter().enumerate() {
                    _mm_storeu_si128(out.as_mut_ptr().add(g * stride + offset).cast(), *sum);
                }
                offset += 16;
            }
        }
        end
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use super::Block;
    use std::arch::aarch64::*;

    pub(super) unsafe fn dot<const N: usize>(
        block: Block<'_>,
        out: &mut [u8],
        from: usize,
    ) -> usize {
        let Block {
            data,
            stride,
            columns,
            tables,
        } = block;
        let end = from + (stride - from) / 16 * 16;
        debug_assert!(data.len() >= columns * stride && out.len() >= N * stride);
        debug_assert!(tables.len() >= columns * N);
        // SAFETY: loads and stores stay inside their shard (`offset + 16 <= end <= stride`), and
        // the table index stays below `columns * N`.
        unsafe {
            let nibble = vdupq_n_u8(15);
            let mut offset = from;
            while offset < end {
                let mut sums = [vdupq_n_u8(0); N];
                for column in 0..columns {
                    let bytes = vld1q_u8(data.as_ptr().add(column * stride + offset));
                    let low = vandq_u8(bytes, nibble);
                    let high = vshrq_n_u8::<4>(bytes);
                    let table = tables.as_ptr().add(column * N).cast::<u8>();
                    for (g, sum) in sums.iter_mut().enumerate() {
                        let lower = vld1q_u8(table.add(32 * g));
                        let upper = vld1q_u8(table.add(32 * g + 16));
                        *sum = veorq_u8(
                            *sum,
                            veorq_u8(vqtbl1q_u8(lower, low), vqtbl1q_u8(upper, high)),
                        );
                    }
                }
                for (g, sum) in sums.iter().enumerate() {
                    vst1q_u8(out.as_mut_ptr().add(g * stride + offset), *sum);
                }
                offset += 16;
            }
        }
        end
    }
}

pub fn video_coefficient(parity: usize, column: usize, row: usize) -> u8 {
    FIELD.inverse[(parity + column) ^ row]
}
pub const AUDIO: [[u8; 4]; 2] = [[0x77, 0x40, 0x38, 0x0e], [0xc7, 0xa7, 0x0d, 0x6c]];
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parity_matches_independent_scalar_products_at_unaligned_lengths() {
        let input: Vec<u8> = (0..259).map(|n| n as u8).collect();
        for c in 0..=255 {
            let mut output = vec![0xaf; 259];
            accumulate(&mut output, &input, c);
            for (i, byte) in output.into_iter().enumerate() {
                assert_eq!(byte, 0xaf ^ product(c, input[i]));
            }
        }
    }
    /// Every kernel this CPU runs agrees with byte-by-byte products, for shard sizes that
    /// leave remainders after whole vectors and for groups of one to four rows.
    #[test]
    fn block_parity_matches_scalar_products_on_every_kernel() {
        let mut isas = vec![Isa::Scalar];
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("ssse3") {
                isas.push(Isa::Ssse3);
            }
            if is_x86_feature_detected!("avx2") {
                isas.push(Isa::Avx2);
            }
        }
        #[cfg(target_arch = "aarch64")]
        isas.push(Isa::Neon);
        let mut seed = 0x1234_5678u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        };
        let mut encoder = Encoder::default();
        for stride in [1, 15, 16, 17, 33, 47, 144, 1040, 1408, 1516] {
            for (columns, rows) in [(1, 1), (3, 2), (7, 5), (12, 8), (146, 30)] {
                let data: Vec<u8> = (0..columns * stride).map(|_| next()).collect();
                let coefficient = |row: usize, column: usize| video_coefficient(rows, column, row);
                let mut expected = vec![0; rows * stride];
                for (row, out) in expected.chunks_exact_mut(stride).enumerate() {
                    for (column, shard) in data.chunks_exact(stride).enumerate() {
                        for (o, &d) in out.iter_mut().zip(shard) {
                            *o ^= product(coefficient(row, column), d);
                        }
                    }
                }
                for &isa in &isas {
                    let mut parity = vec![0xa5; rows * stride];
                    encoder.encode_with(isa, &data, &mut parity, stride, coefficient);
                    assert!(
                        parity == expected,
                        "{isa:?}, stride {stride}, {columns} × {rows}"
                    );
                }
            }
        }
    }
    #[test]
    fn recovers_two_missing_data_shards() {
        let data = [[0xa3, 0x55], [0xf0, 0x81], [0x9f, 0x33]];
        let mut parity = [[0; 2]; 2];
        for (r, p) in parity.iter_mut().enumerate() {
            for (c, d) in data.iter().enumerate() {
                accumulate(p, d, video_coefficient(2, c, r));
            }
        }
        // Only shard 1 survived. Eliminate it, then solve the two remaining equations.
        for (r, p) in parity.iter_mut().enumerate() {
            accumulate(p, &data[1], video_coefficient(2, 1, r));
        }
        let [a, b, c, d] = [
            video_coefficient(2, 0, 0),
            video_coefficient(2, 2, 0),
            video_coefficient(2, 0, 1),
            video_coefficient(2, 2, 1),
        ];
        let det = FIELD.inverse[(product(a, d) ^ product(b, c)) as usize];
        for i in 0..2 {
            assert_eq!(
                product(det, product(d, parity[0][i]) ^ product(b, parity[1][i])),
                data[0][i]
            );
            assert_eq!(
                product(det, product(c, parity[0][i]) ^ product(a, parity[1][i])),
                data[2][i]
            );
        }
    }
}
