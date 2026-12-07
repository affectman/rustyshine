#[cfg(all(feature = "driver", target_os = "windows"))]
mod driver;

#[cfg(any(test, all(feature = "driver", target_os = "windows")))]
mod pads;
