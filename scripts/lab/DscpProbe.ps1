# The priority class of the stream datagrams that pass this guest's network card: those the
# host installed here sends, or those that arrive from the stream's ports of the PC.
# Test-LabPriority.ps1 on the PC starts a capture here, has a stream run and asks for the count:
#
#   DscpProbe.ps1 -Start    capture UDP of ports 47998 and 48000 with pktmon
#   DscpProbe.ps1 -Stop     stop and print how many datagrams came with which DSCP class
#
# Runs as administrator in Windows PowerShell 5.1.
param([switch]$Start, [switch]$Stop)
$ErrorActionPreference = 'Stop'
$dir = 'C:\lab\priority'
$etl = Join-Path $dir 'capture.etl'
$pcap = Join-Path $dir 'capture.pcapng'
$streams = @{ 47998 = 'video'; 48000 = 'audio' }

# pktmon answers a stop without a capture on stderr, which 5.1 would turn into an exception.
function Stop-Capture { & { $ErrorActionPreference = 'Continue'; pktmon stop 2>&1 | Out-Null } }

if ($Start) {
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    Stop-Capture
    pktmon filter remove | Out-Null
    foreach ($port in $streams.Keys) { pktmon filter add $streams[$port] -t UDP -p $port | Out-Null }
    Remove-Item -LiteralPath $etl, $pcap -ErrorAction SilentlyContinue
    # Network cards only: every other layer of the stack would show the same datagram again.
    pktmon start --capture --comp nics --pkt-size 64 --file-name $etl | Out-Null
    if ($LASTEXITCODE) { throw "pktmon start exited with $LASTEXITCODE" }
    'capturing'
}

if ($Stop) {
    Stop-Capture
    pktmon etl2pcap $etl --out $pcap | Out-Null
    if ($LASTEXITCODE) { throw "pktmon etl2pcap exited with $LASTEXITCODE" }
    pktmon filter remove | Out-Null
    $data = [IO.File]::ReadAllBytes($pcap)
    $counts = @{}
    $offset = 0
    while ($offset + 12 -le $data.Length) {
        $kind = [BitConverter]::ToUInt32($data, $offset)
        $length = [BitConverter]::ToUInt32($data, $offset + 4)
        if ($length -lt 12 -or $offset + $length -gt $data.Length) { break }
        # An enhanced packet block: interface, two words of time, captured and original
        # lengths, then the frame.
        if ($kind -eq 6 -and [BitConverter]::ToUInt32($data, $offset + 20) -ge 42) {
            $frame = $offset + 28
            $ethertype = [int]$data[$frame + 12] * 256 + $data[$frame + 13]
            $ip = $frame + 14
            if ($ethertype -eq 0x8100) {
                $ethertype = [int]$data[$frame + 16] * 256 + $data[$frame + 17]
                $ip = $frame + 18
            }
            if ($ethertype -eq 0x0800 -and $data[$ip + 9] -eq 17) {
                $header = ($data[$ip] -band 15) * 4
                $source = [int]$data[$ip + $header] * 256 + $data[$ip + $header + 1]
                if ($streams.ContainsKey($source)) {
                    # The class is the upper six bits of the second byte of the IP header.
                    $key = '{0} DSCP {1}' -f $streams[$source], [int][math]::Floor($data[$ip + 1] / 4)
                    $counts[$key] = 1 + [int]$counts[$key]
                }
            }
        }
        $offset += $length
    }
    foreach ($key in ($counts.Keys | Sort-Object)) { '{0}: {1} datagrams' -f $key, $counts[$key] }
    Remove-Item -LiteralPath $dir -Recurse -Force
}
