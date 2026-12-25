//! macOS'ta canlı ses yolunun iş parçacığı öncelikleri. Hiçbiri root istemez.
//!
//! Yeni iş parçacığı önceliği yaratandan almaz, bu yüzden her biri kendi önceliğini ister.
//! Yalnız ses gecikince duyulan iş parçacıkları bunu çağırır; API, veritabanı ve görseller çağırmaz.

/// SDR okuma, DSP ve welle-cli boruları: derleme gibi normal öncelikli işlerin önüne geçer.
pub fn live_audio() {
    #[cfg(target_os = "macos")]
    unsafe {
        let class = libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE;
        if libc::pthread_set_qos_class_self_np(class, 0) != 0 {
            tracing::warn!("Canlı ses iş parçacığının önceliği yükseltilemedi");
        }
    }
}

/// 20 ms'de bir çok kısa çalışan ses tiki: CoreAudio'nun kendi iş parçacığı gibi zaman kısıtlı.
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub fn audio_clock(period: std::time::Duration) {
    #[cfg(target_os = "macos")]
    #[allow(deprecated)] // libc, mach2 kasasını önerir; üç çağrı için bağımlılık eklenmedi.
    unsafe {
        let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
        libc::mach_timebase_info(&mut base);
        let ticks = |ns: u128| (ns * u128::from(base.denom) / u128::from(base.numer.max(1))) as u32;
        // Tik normalde 1 ms'den kısa sürer ve 10 ms içinde bitmesi yeter.
        let mut policy = libc::thread_time_constraint_policy {
            period: ticks(period.as_nanos()),
            computation: ticks(2_000_000),
            constraint: ticks(10_000_000),
            preemptible: 1,
        };
        let result = libc::thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            libc::THREAD_TIME_CONSTRAINT_POLICY as _,
            (&raw mut policy).cast(),
            libc::THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        );
        if result != libc::KERN_SUCCESS {
            tracing::warn!(result, "Ses tiki zaman kısıtlı çalıştırılamadı");
            live_audio();
        }
    }
}

/// `open` sırasında kitaplığın kurduğu iş parçacıklarını da canlı ses önceliğine alır.
///
/// UHD'nin USB olaylarını işleyen iş parçacığı bizim kodumuzda değil. O gecikirse IQ okuması da
/// bekler. libusb'ninki adlıdır (`org.libusb.*`), UHD'ninkiler adsız; bizimkilere dokunulmaz.
pub fn with_live_helpers<T>(open: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "macos")]
    {
        let before = threads();
        let result = open();
        let mut raised = 0;
        for port in threads() {
            if !before.contains(&port) {
                raised += usize::from(unsafe { raise(port) });
            }
        }
        tracing::info!(raised, "SDR kitaplığının iş parçacıkları canlı ses önceliğinde");
        result
    }
    #[cfg(not(target_os = "macos"))]
    open()
}

#[cfg(target_os = "macos")]
extern "C" {
    // <pthread/qos.h>; dönen tutamaç bırakılana dek öncelik sürer. libc kasasında yok.
    fn pthread_override_qos_class_start_np(
        thread: libc::pthread_t,
        class: libc::qos_class_t,
        relative: libc::c_int,
    ) -> *mut libc::c_void;
}

#[cfg(target_os = "macos")]
unsafe fn raise(port: libc::mach_port_t) -> bool {
    let thread = libc::pthread_from_mach_thread_np(port);
    let mut name = [0; 64];
    if thread == 0 || libc::pthread_getname_np(thread, name.as_mut_ptr(), name.len()) != 0 {
        return false;
    }
    let name = std::ffi::CStr::from_ptr(name.as_ptr()).to_bytes();
    if name.starts_with(b"tokio") || name.starts_with(b"memre") {
        return false;
    }
    let class = libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE;
    !pthread_override_qos_class_start_np(thread, class, 0).is_null()
}

/// Sürecin iş parçacıklarının Mach kapıları.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn threads() -> Vec<libc::mach_port_t> {
    unsafe {
        let task = libc::mach_task_self();
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        if libc::task_threads(task, &mut list, &mut count) != libc::KERN_SUCCESS {
            return Vec::new();
        }
        let ports = std::slice::from_raw_parts(list, count as usize).to_vec();
        let size = count as usize * size_of::<libc::mach_port_t>();
        libc::vm_deallocate(task, list as libc::vm_address_t, size);
        ports
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn priority(port: libc::mach_port_t) -> i32 {
        unsafe {
            let mut info: libc::thread_extended_info = std::mem::zeroed();
            let mut count = (size_of_val(&info) / size_of::<i32>()) as u32;
            let flavor = libc::THREAD_EXTENDED_INFO as _;
            libc::thread_info(port, flavor, (&raw mut info).cast(), &mut count);
            info.pth_curpri
        }
    }

    fn own_port() -> libc::mach_port_t {
        unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) }
    }

    #[test]
    fn only_live_threads_outrank_a_normal_thread() {
        let run = |setup: fn()| {
            std::thread::spawn(move || {
                setup();
                priority(own_port())
            })
            .join()
            .unwrap()
        };
        let normal = run(|| {});
        let live = run(live_audio);
        let clock = run(|| audio_clock(std::time::Duration::from_millis(20)));
        assert!(live > normal, "live={live} normal={normal}");
        assert!(clock > 80, "clock={clock}");
    }

    #[test]
    fn helper_threads_created_while_opening_are_raised() {
        extern "C" fn wait(_: *mut libc::c_void) -> *mut libc::c_void {
            unsafe { libc::pthread_setname_np(c"org.libusb.test".as_ptr()) };
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::ptr::null_mut()
        }
        let start = || unsafe {
            let mut thread = std::mem::zeroed();
            assert_eq!(
                libc::pthread_create(&mut thread, std::ptr::null(), wait, std::ptr::null_mut()),
                0
            );
            thread
        };
        let normal = start();
        let helper = with_live_helpers(start);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let of = |thread| priority(unsafe { libc::pthread_mach_thread_np(thread) });
        assert!(of(helper) > of(normal), "{} {}", of(helper), of(normal));
        unsafe {
            libc::pthread_join(helper, std::ptr::null_mut());
            libc::pthread_join(normal, std::ptr::null_mut());
        }
    }
}
