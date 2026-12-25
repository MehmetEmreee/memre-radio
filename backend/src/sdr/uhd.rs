use super::{RxStats, SdrSource};
use anyhow::{ensure, Result};
use rustfft::num_complex::Complex32;
use std::ffi::{c_char, c_void, CStr, CString};

extern "C" {
    fn memre_open(
        name: *mut c_char,
        serial: *mut c_char,
        error: *mut c_char,
        cap: usize,
    ) -> *mut c_void;
    fn memre_close(handle: *mut c_void);
    fn memre_channels(handle: *mut c_void) -> usize;
    fn memre_idle(handle: *mut c_void) -> i32;
    fn memre_set_input(handle: *mut c_void, channel: usize, antenna: *const c_char) -> i32;
    fn memre_set_dual(handle: *mut c_void, dual: bool) -> i32;
    fn memre_gain(handle: *mut c_void, gain: f64, agc: bool) -> i32;
    fn memre_get_gain(handle: *mut c_void, actual: *mut f64) -> i32;
    fn memre_configure(
        handle: *mut c_void,
        hz: f64,
        rate: f64,
        lo_offset: f64,
        actual: *mut f64,
    ) -> i32;
    fn memre_recv(
        handle: *mut c_void,
        samples: *mut f32,
        second: *mut f32,
        len: usize,
        read: *mut usize,
    ) -> i32;
    fn memre_rx_stats(handle: *mut c_void, overflows: *mut u64, lost_samples: *mut u64);
    fn uhd_get_last_error(error: *mut c_char, cap: usize) -> i32;
}

const CAPACITY: usize = 512;
type Text = [c_char; CAPACITY];

fn string(buffer: &Text) -> String {
    unsafe { CStr::from_ptr(buffer.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn last_error() -> String {
    let mut buffer = [0; CAPACITY];
    unsafe {
        uhd_get_last_error(buffer.as_mut_ptr(), buffer.len());
    }
    string(&buffer)
}

pub struct UhdB200Source {
    handle: *mut c_void,
    channels: usize,
    dual: bool,
    scratch: Vec<Complex32>,
}

// The RX handle has a single owner and all UHD operations run serially on the RF worker.
unsafe impl Send for UhdB200Source {}

impl UhdB200Source {
    pub fn open() -> Result<(Self, Option<String>, Option<String>)> {
        let (mut name, mut serial, mut error) = ([0; CAPACITY], [0; CAPACITY], [0; CAPACITY]);
        let handle = unsafe {
            memre_open(
                name.as_mut_ptr(),
                serial.as_mut_ptr(),
                error.as_mut_ptr(),
                CAPACITY,
            )
        };
        ensure!(!handle.is_null(), "{}", string(&error));
        let channels = unsafe { memre_channels(handle) }.max(1);
        let optional = |buffer| match string(buffer) {
            value if value.is_empty() => None,
            value => Some(value),
        };
        Ok((
            Self {
                handle,
                channels,
                dual: false,
                scratch: Vec::new(),
            },
            optional(&name),
            optional(&serial),
        ))
    }
}

impl Drop for UhdB200Source {
    fn drop(&mut self) {
        unsafe { memre_close(self.handle) }
    }
}

impl SdrSource for UhdB200Source {
    fn fm_rate(&self) -> u32 {
        crate::dab::RATE
    }

    fn supports_wideband(&self) -> bool {
        true
    }

    fn rx_channels(&self) -> usize {
        self.channels
    }

    fn set_dual_rx(&mut self, dual: bool) -> Result<()> {
        let dual = dual && self.channels >= 2;
        if self.dual != dual {
            ensure!(
                unsafe { memre_set_dual(self.handle, dual) } == 0,
                "UHD çift RX modu değiştirilemedi: {}",
                last_error()
            );
            self.dual = dual;
        }
        Ok(())
    }

    fn set_rx_input(&mut self, channel: usize, antenna: &str) -> Result<()> {
        let channel = if channel < self.channels { channel } else { 0 };
        let ant = CString::new(antenna)?;
        ensure!(
            unsafe { memre_set_input(self.handle, channel, ant.as_ptr()) } == 0,
            "UHD RX girişi değiştirilemedi: {}",
            last_error()
        );
        self.dual = false;
        Ok(())
    }

    fn configure(&mut self, freq_khz: u32, rate: u32) -> Result<u32> {
        self.set_dual_rx(false)?;
        self.configure_with_offset(freq_khz, rate, 0.0)
    }

    fn configure_with_offset(
        &mut self,
        freq_khz: u32,
        rate: u32,
        lo_offset_hz: f64,
    ) -> Result<u32> {
        let mut actual = 0.0;
        let status = unsafe {
            memre_configure(
                self.handle,
                f64::from(freq_khz) * 1000.0,
                rate.into(),
                lo_offset_hz,
                &mut actual,
            )
        };
        ensure!(
            status == 0,
            "UHD frekansı veya örnekleme hızını ayarlayamadı: {}",
            last_error()
        );
        ensure!(
            (actual - f64::from(rate)).abs() < 10.0 || (rate == super::SCAN_RATE && actual >= 6e6),
            "UHD örnekleme hızı {actual} Hz, istenen hız {rate} Hz"
        );
        Ok(actual.round() as u32)
    }

    fn gain(&mut self, db: f32, agc: bool) -> Result<()> {
        ensure!(
            unsafe { memre_gain(self.handle, db.into(), agc) } == 0,
            "UHD kazancı ayarlanamadı: {}",
            last_error()
        );
        Ok(())
    }

    fn actual_gain(&self) -> Option<f32> {
        let mut actual = 0.0;
        if unsafe { memre_get_gain(self.handle, &mut actual) } == 0 && actual.is_finite() {
            Some(actual as f32)
        } else {
            None
        }
    }

    fn read(&mut self, samples: &mut [Complex32]) -> Result<usize> {
        let second_ptr = if self.dual {
            if self.scratch.len() < samples.len() {
                self.scratch.resize(samples.len(), Complex32::default());
            }
            self.scratch.as_mut_ptr().cast()
        } else {
            std::ptr::null_mut()
        };
        let mut read = 0;
        let result = unsafe {
            memre_recv(
                self.handle,
                samples.as_mut_ptr().cast(),
                second_ptr,
                samples.len(),
                &mut read,
            )
        };
        if result == 2 {
            tracing::warn!("UHD RX overflow: IQ örnekleri atlandı");
            return Ok(read);
        }
        ensure!(result == 0, "UHD IQ okuma hatası: {}", last_error());
        Ok(read)
    }

    fn read_dual(
        &mut self,
        primary: &mut [Complex32],
        secondary: &mut [Complex32],
    ) -> Result<(usize, bool)> {
        if !self.dual {
            return Ok((self.read(primary)?, false));
        }
        let len = primary.len().min(secondary.len());
        let mut read = 0;
        let result = unsafe {
            memre_recv(
                self.handle,
                primary.as_mut_ptr().cast(),
                secondary.as_mut_ptr().cast(),
                len,
                &mut read,
            )
        };
        if result == 2 {
            tracing::warn!("UHD RX overflow: IQ örnekleri atlandı");
            return Ok((read, true));
        }
        ensure!(result == 0, "UHD IQ okuma hatası: {}", last_error());
        Ok((read, true))
    }

    fn idle(&mut self) -> Result<()> {
        ensure!(
            unsafe { memre_idle(self.handle) } == 0,
            "UHD akışı durdurulamadı: {}",
            last_error()
        );
        Ok(())
    }

    fn rx_stats(&self) -> RxStats {
        let mut stats = RxStats::default();
        unsafe { memre_rx_stats(self.handle, &mut stats.overflows, &mut stats.lost_samples) };
        stats
    }

    fn realtime(&self) -> bool {
        true
    }
}
