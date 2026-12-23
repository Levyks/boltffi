//! Time spent inside Rust for shapes whose cost is mostly not the crossing.
//!
//! Calls the exported C ABI from Rust, so no binding can go below these numbers.
use std::{hint::black_box, time::Instant};

use boltffi::__private::FfiBuf;
use ffi_bench as _;

#[repr(C)]
struct Span {
    ptr: *const u8,
    len: usize,
}

unsafe extern "C" {
    fn boltffi_function_9ffi_bench11echo_string(value: Span) -> FfiBuf;
    fn boltffi_function_9ffi_bench11make_string(length: u32) -> FfiBuf;
    fn boltffi_function_9ffi_bench10echo_bytes(value: Span) -> FfiBuf;
    fn boltffi_function_9ffi_bench10make_bytes(length: u32) -> FfiBuf;
    fn boltffi_function_9ffi_bench11echo_points(value: Span) -> FfiBuf;
    fn boltffi_init_class_9ffi_bench8EventBus3new() -> u64;
    fn boltffi_method_class_9ffi_bench8EventBus9emit_ints(bus: u64, count: i32) -> i32;
    fn boltffi_stream_9ffi_bench8EventBus4ints_subscribe(bus: u64) -> u64;
    fn boltffi_stream_9ffi_bench8EventBus4ints_pop_batch(stream: u64, output: Span) -> usize;
}

fn report(name: &str, operations: u32, mut call: impl FnMut()) {
    let mut samples = (0..7)
        .map(|_| {
            let iterations = 200_000 / operations;
            let start = Instant::now();
            (0..iterations).for_each(|_| call());
            start.elapsed().as_nanos() as f64 / f64::from(iterations * operations)
        })
        .collect::<Vec<_>>();
    samples.sort_by(f64::total_cmp);
    println!("{name:<28}{:>10.1} ns", samples[3]);
}

fn wire(length: usize) -> Vec<u8> {
    let mut bytes = (length as u32).to_le_bytes().to_vec();
    bytes.resize(length + 4, b'x');
    bytes
}

fn span(bytes: &[u8]) -> Span {
    Span {
        ptr: black_box(bytes.as_ptr()),
        len: bytes.len(),
    }
}

fn main() {
    let (small, text, block, large) = (wire(5), wire(1024), wire(4096), wire(65536));
    let points = vec![0u64; 200];
    unsafe {
        report("string/echo_5", 1, || drop(boltffi_function_9ffi_bench11echo_string(span(&small))));
        report("string/echo_1k", 1, || drop(boltffi_function_9ffi_bench11echo_string(span(&text))));
        report("string/output_1k", 1, || drop(boltffi_function_9ffi_bench11make_string(1024)));
        report("bytes/echo_4k", 1, || drop(boltffi_function_9ffi_bench10echo_bytes(span(&block))));
        report("bytes/echo_64k", 20, || (0..20).for_each(|_| drop(boltffi_function_9ffi_bench10echo_bytes(span(&large)))));
        report("bytes/output_4k", 1, || drop(boltffi_function_9ffi_bench10make_bytes(4096)));
        report("vec/points_100", 1, || {
            drop(boltffi_function_9ffi_bench11echo_points(Span { ptr: points.as_ptr().cast(), len: 1600 }))
        });
        let bus = boltffi_init_class_9ffi_bench8EventBus3new();
        let stream = boltffi_stream_9ffi_bench8EventBus4ints_subscribe(bus);
        let mut items = [0i32; 512];
        report("stream/i32_batch_x512", 512, || {
            boltffi_method_class_9ffi_bench8EventBus9emit_ints(bus, 512);
            boltffi_stream_9ffi_bench8EventBus4ints_pop_batch(
                stream,
                Span { ptr: items.as_mut_ptr().cast(), len: 512 },
            );
        });
    }
}
