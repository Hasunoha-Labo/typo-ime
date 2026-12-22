//! Runs the phone probe's scorer on this machine, to check it and the fixture before a phone run:
//! `cargo run --release --features zenz --example zenz-probe -- MODEL POOLS ['{"gpu":true}']`.

use std::ffi::{CStr, CString};

use typo_ime_cli::zenz_probe::{zenz_probe_free, zenz_probe_run};

fn main() {
    let args: Vec<CString> = std::env::args()
        .skip(1)
        .map(|a| CString::new(a).expect("an argument holds NUL"))
        .collect();
    let options = CString::from(c"{}");
    let (model, pools, options) = match args.as_slice() {
        [model, pools] => (model, pools, &options),
        [model, pools, options] => (model, pools, options),
        _ => {
            eprintln!("usage: zenz-probe MODEL POOLS [OPTIONS]");
            std::process::exit(2);
        }
    };
    // SAFETY: the three are NUL-terminated, and the report is freed once, after its last use.
    unsafe {
        let report = zenz_probe_run(model.as_ptr(), pools.as_ptr(), options.as_ptr());
        if report.is_null() {
            std::process::exit(1);
        }
        println!("{}", CStr::from_ptr(report).to_string_lossy());
        zenz_probe_free(report);
    }
}
