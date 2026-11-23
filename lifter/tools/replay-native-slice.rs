//! Benchmark the already qualified original-register operands on one host CPU.
use std::{
    arch::x86_64::{__cpuid, __rdtscp, _mm_lfence},
    ffi::{CStr, CString, c_void},
    hint::black_box,
    os::unix::ffi::OsStrExt,
    path::Path,
    time::Instant,
};

type Replay = unsafe extern "C" fn(*const u8, *mut u8);

unsafe extern "C" {
    fn dlopen(path: *const std::ffi::c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
    fn dlerror() -> *const std::ffi::c_char;
}

fn replay(path: &Path) -> Replay {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let handle = unsafe { dlopen(path.as_ptr(), 2) };
    let symbol = if handle.is_null() {
        handle
    } else {
        unsafe { dlsym(handle, c"cg_replay_slice".as_ptr()) }
    };
    assert!(
        !symbol.is_null(),
        "{}",
        unsafe { CStr::from_ptr(dlerror()) }.to_string_lossy()
    );
    // Keep both images mapped until process exit.
    unsafe { std::mem::transmute::<*mut c_void, Replay>(symbol) }
}

fn tsc() -> (u64, u32) {
    let mut host_cpu = 0;
    unsafe {
        _mm_lfence();
        let ticks = __rdtscp(&mut host_cpu);
        _mm_lfence();
        (ticks, host_cpu)
    }
}

fn measure(function: Replay, input: &[u8], count: usize) -> (f64, f64) {
    let mut output = [0u8; 16];
    let start = Instant::now();
    let (a, cpu_a) = tsc();
    for _ in 0..count {
        unsafe { function(input.as_ptr(), output.as_mut_ptr()) };
    }
    let (b, cpu_b) = tsc();
    let ns = start.elapsed().as_nanos();
    black_box(output);
    assert_eq!(cpu_a, cpu_b, "CPU migrated during measurement");
    ((b - a) as f64 / count as f64, ns as f64 / count as f64)
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    let [_, sample, baseline, candidate] = args.as_slice() else {
        panic!("usage: replay-native-slice PRIVATE_CAPTURE BASELINE_SO CANDIDATE_SO");
    };
    assert!(
        std::is_x86_feature_detected!("avx2")
            && std::is_x86_feature_detected!("fma")
            && std::is_x86_feature_detected!("bmi1")
            && std::is_x86_feature_detected!("bmi2")
            && std::is_x86_feature_detected!("f16c")
            && std::is_x86_feature_detected!("lzcnt")
            && std::is_x86_feature_detected!("movbe")
    );
    assert!(__cpuid(0x8000_0000).eax >= 0x8000_0007);
    assert_ne!(__cpuid(0x8000_0001).edx & (1 << 27), 0, "no RDTSCP");
    assert_ne!(__cpuid(0x8000_0007).edx & (1 << 8), 0, "no invariant TSC");
    let receipt = std::fs::read(sample).unwrap();
    assert_eq!(receipt.len(), 88);
    assert_eq!(&receipt[..8], b"ZSRSRA\0\x01");
    let input = &receipt[32..64];
    let expected = &receipt[64..80];
    let functions = [replay(Path::new(baseline)), replay(Path::new(candidate))];
    for (label, function) in ["baseline", "candidate"].into_iter().zip(functions) {
        let mut output = [0u8; 16];
        unsafe { function(input.as_ptr(), output.as_mut_ptr()) };
        assert!(
            output == expected,
            "{label}: packed guest result differs from real capture"
        );
    }
    println!("Both complete 128-bit guest writes match capture. No other guest effects admitted.");
    for f in functions {
        black_box(measure(f, input, 100_000));
    }
    println!("pass,product,calls,tsc_ticks_per_call,ns_per_call");
    for pass in 0..12 {
        for offset in 0..2 {
            let j = (pass + offset) % 2;
            let count = 1_000_000;
            let (ticks, ns) = measure(functions[j], input, count);
            println!(
                "{pass},{},{count},{ticks:.6},{ns:.6}",
                ["baseline", "candidate"][j]
            );
        }
    }
}
