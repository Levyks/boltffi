# Java GraalVM FFI benchmark

Compares the static GraalVM binding with dynamic JNI for every FFI shape BoltFFI
generates for Java. Both programs are Native Image executables with PGO, built
from the same Java consumer and the same Rust crate; only the binding differs.

## Run it

```powershell
cargo build -p boltffi_cli
./benchmarks/harnesses/java-graalvm-bench/run-bench.ps1 -GraalVmHome C:\path\to\graalvm-25
```

On Linux use `run-bench.sh` (`-b`, `-r`, `-f` match the options below). The
`Dockerfile` has the toolchain; run this from the repository root:

```sh
docker build -t boltffi-graalvm-bench -f benchmarks/harnesses/java-graalvm-bench/Dockerfile .
docker run -d --name boltffi-ffi-bench boltffi-graalvm-bench
git ls-files -z -co --exclude-standard | tar --null -T - -cf - | docker exec -i boltffi-ffi-bench tar -xf - -C /work
docker exec boltffi-ffi-bench sh -c 'cargo build -p boltffi_cli && benchmarks/harnesses/java-graalvm-bench/run-bench.sh'
```

- `-Build static|jni|none` rebuilds only what changed.
- `-Filter vec/` runs a group; `-Runs 5` sets the number of passes.
- Both programs first run correctness checks, including 1,200 mostly virtual
  threads and a Rust thread that stays alive after calling into Java.
- Passes measured while the machine was busy are dropped and counted.
- `cargo run --release --example floor` (in `rust/`) times the Rust side alone,
  which is the lower bound for any binding.

## How each shape is lowered

| Shape | Lowering |
| --- | --- |
| Primitive, handle, unit enum | Arguments and result in registers, through a typed C shim |
| Option, small fallible result, direct record result | Words or bytes in a C thread-local block, read right after the call |
| Direct record argument | Per-thread arena slice instead of a direct buffer per record |
| Primitive array argument | The pinned heap array itself, no copy |
| Encoded argument | Address of the pooled direct buffer, no copy |
| Encoded result up to 256 bytes (not on Windows) | Copied to the thread-local block and freed in the same native call |
| Encoded callback result up to 256 bytes | Written to the caller's block; C builds the Rust buffer |
| Other `String` or `byte[]` result | Read straight from the Rust buffer, one copy |
| Primitive array result | Copied straight into the typed array, one copy |
| Other encoded or record-list result | One bulk copy, then decoded from the heap |
| Callback from a Rust thread | The thread stays attached from its second callback until it exits |

Results use a C thread-local block and not `StackValue`: Native Image refuses
`StackValue` in methods that may run on a virtual thread. The block is written
only after the Rust call returns, so nested callbacks cannot overwrite it.

## Results

### Windows

Windows x64, Oracle GraalVM 25, nanoseconds per operation, medians of
3 clean passes. The two columns come from separate runs on the same day. "Tie" means the ranges of the two programs overlap.

| Scenario | JNI | Static | Speedup |
| --- | ---: | ---: | ---: |
| `async/callback_i32` | 327.5 | 251.2 | 1.30x |
| `async/callback_string` | 810.9 | 599.8 | 1.35x |
| `async/i32` | 180.4 | 143.3 | 1.26x |
| `async/method` | 180.2 | 144.3 | 1.25x |
| `async/point` | 287.2 | 162.3 | 1.77x |
| `async/result` | 181.7 | 146.4 | 1.24x |
| `async/string` | 358.1 | 261.9 | 1.37x |
| `async/thread_wake` | 68147.9 | 63527.2 | 1.07x (tie) |
| `builtin/duration` | 86.1 | 48.7 | 1.77x |
| `builtin/system_time` | 116.0 | 77.0 | 1.51x |
| `bytes/echo_4k` | 810.9 | 507.0 | 1.60x |
| `bytes/echo_64` | 136.5 | 93.0 | 1.47x |
| `bytes/echo_64k` | 40168.9 | 40678.8 | 0.99x (tie) |
| `bytes/input_4k` | 66.5 | 53.3 | 1.25x |
| `bytes/output_4k` | 582.7 | 379.1 | 1.54x |
| `callback/i32` | 37.6 | 20.7 | 1.82x |
| `callback/i32_vec_16` | 194.8 | 125.6 | 1.55x |
| `callback/option` | 61.0 | 25.7 | 2.37x |
| `callback/pass_handler` | 101.7 | 65.5 | 1.55x |
| `callback/point` | 116.8 | 54.7 | 2.14x |
| `callback/result` | 44.6 | 31.5 | 1.42x |
| `callback/rust_thread_x1000` | 5387.3 | 106.6 | 50.54x |
| `callback/string` | 262.6 | 189.6 | 1.39x |
| `callback/void` | 37.8 | 20.6 | 1.83x |
| `class/as_argument` | 6.9 | 3.0 | 2.30x |
| `class/get` | 6.9 | 3.0 | 2.30x |
| `class/new_close` | 61.3 | 53.9 | 1.14x |
| `class/option` | 24.9 | 4.2 | 5.93x |
| `class/point` | 28.8 | 6.8 | 4.24x |
| `class/result` | 7.8 | 5.3 | 1.47x |
| `class/static` | 6.2 | 2.8 | 2.21x |
| `class/string` | 115.8 | 95.0 | 1.22x |
| `class/void_arg` | 7.5 | 3.3 | 2.27x |
| `closure/i32_once` | 98.7 | 63.6 | 1.55x |
| `closure/i32_x100` | 40.0 | 22.3 | 1.79x |
| `closure/point` | 296.6 | 111.7 | 2.66x |
| `closure/string` | 500.1 | 323.0 | 1.55x |
| `custom/email` | 175.1 | 130.1 | 1.35x |
| `enum/data` | 95.2 | 58.1 | 1.64x |
| `enum/unit` | 7.3 | 3.8 | 1.92x |
| `option/i32_none` | 8.1 | 3.7 | 2.19x |
| `option/i32_some` | 38.7 | 8.2 | 4.72x |
| `option/point` | 87.0 | 53.1 | 1.64x |
| `option/string` | 130.3 | 91.5 | 1.42x |
| `primitive/add_f64` | 6.6 | 2.8 | 2.36x |
| `primitive/add_i32` | 6.1 | 2.3 | 2.65x |
| `primitive/bool` | 6.3 | 3.0 | 2.10x |
| `primitive/eight_args` | 9.2 | 5.5 | 1.67x |
| `primitive/f32` | 6.7 | 2.6 | 2.58x |
| `primitive/i64` | 6.1 | 2.2 | 2.77x |
| `primitive/i8` | 6.0 | 2.8 | 2.14x |
| `primitive/noop` | 5.8 | 2.1 | 2.76x |
| `primitive/u16` | 5.9 | 2.8 | 2.11x |
| `record/direct_echo` | 147.1 | 21.3 | 6.91x |
| `record/direct_two_args` | 277.9 | 27.3 | 10.18x |
| `record/encoded_echo` | 194.6 | 142.4 | 1.37x |
| `record/encoded_mut_method` | 258.6 | 211.4 | 1.22x |
| `record/method` | 130.9 | 18.1 | 7.23x |
| `record/mut_method` | 131.8 | 20.0 | 6.59x |
| `record/static_method` | 29.2 | 6.1 | 4.79x |
| `result/i32_err` | 685.0 | 314.6 | 2.18x |
| `result/i32_ok` | 8.2 | 5.1 | 1.61x |
| `result/point_ok` | 36.4 | 17.6 | 2.07x |
| `result/string_ok` | 115.8 | 100.6 | 1.15x |
| `result/void_ok` | 11.3 | 4.2 | 2.69x |
| `rust_trait/i32` | 8.3 | 4.8 | 1.73x |
| `rust_trait/point` | 95.0 | 23.9 | 3.97x |
| `rust_trait/string` | 162.6 | 110.2 | 1.48x |
| `stream/i32_batch_x512` | 34.0 | 34.1 | 1.00x (tie) |
| `stream/i32_callback_x512` | 201.5 | 131.2 | 1.54x |
| `stream/i32_pop_one` | 96.8 | 63.2 | 1.53x |
| `stream/message_batch_x512` | 109.9 | 107.8 | 1.02x (tie) |
| `stream/point_batch_x512` | 39.7 | 41.3 | 0.96x (tie) |
| `string/echo_1k` | 349.7 | 259.1 | 1.35x |
| `string/echo_5` | 151.7 | 105.5 | 1.44x |
| `string/echo_unicode` | 195.9 | 169.2 | 1.16x |
| `string/input_5` | 32.9 | 14.6 | 2.25x |
| `string/output_1k` | 265.1 | 192.3 | 1.38x |
| `vec/f64_input_1k` | 34.4 | 12.5 | 2.75x |
| `vec/i32_echo_10k` | 6715.5 | 3341.3 | 2.01x |
| `vec/i32_echo_16` | 146.1 | 48.9 | 2.99x |
| `vec/i32_input_10k` | 35.1 | 12.5 | 2.81x |
| `vec/i32_input_16` | 37.3 | 12.4 | 3.01x |
| `vec/map_8` | 887.6 | 854.7 | 1.04x (tie) |
| `vec/nested_3x4` | 279.4 | 251.4 | 1.11x (tie) |
| `vec/points_100` | 638.4 | 447.1 | 1.43x |
| `vec/strings_4` | 336.3 | 261.4 | 1.29x |

The `stream/*_batch` rows spend their time in the
Rust producer (about 33 ns per item without any Java), `bytes/echo_64k` swings
by 2x between passes in both programs, and `async/thread_wake` is dominated by
starting an OS thread. `vec/map_8` has a faster median, but within noise.

Part of the gain is on the Java side of the static variant (the record arena and
single-copy results), not only in the call itself.

### Linux

Docker on WSL2 (Oracle Linux 10, same machine and GraalVM), median of the 4 clean
passes out of 5. The WSL2 kernel affects the rows that enter the kernel.

| Scenario | JNI | Static | Speedup |
| --- | ---: | ---: | ---: |
| `async/callback_i32` | 244.8 | 168.8 | 1.45x |
| `async/callback_string` | 558.4 | 379.9 | 1.47x |
| `async/i32` | 118.9 | 95.2 | 1.25x |
| `async/method` | 117.8 | 102.7 | 1.15x |
| `async/point` | 342.8 | 119.9 | 2.86x |
| `async/result` | 117.8 | 91.7 | 1.28x |
| `async/string` | 214.4 | 149.9 | 1.43x |
| `async/thread_wake` | 118288.0 | 118799.1 | 1.00x (tie) |
| `builtin/duration` | 66.3 | 40.5 | 1.64x |
| `builtin/system_time` | 83.1 | 62.0 | 1.34x |
| `bytes/echo_4k` | 651.8 | 313.0 | 2.08x |
| `bytes/echo_64` | 98.6 | 47.3 | 2.08x |
| `bytes/echo_64k` | 11265.9 | 6609.4 | 1.70x |
| `bytes/input_4k` | 65.6 | 46.3 | 1.42x |
| `bytes/output_4k` | 473.6 | 321.8 | 1.47x |
| `callback/i32` | 31.1 | 14.9 | 2.09x |
| `callback/i32_vec_16` | 124.0 | 65.2 | 1.90x |
| `callback/option` | 44.3 | 16.8 | 2.64x |
| `callback/pass_handler` | 84.4 | 54.5 | 1.55x |
| `callback/point` | 96.6 | 51.2 | 1.89x |
| `callback/result` | 33.0 | 18.8 | 1.76x |
| `callback/rust_thread_x1000` | 1636.5 | 100.9 | 16.22x |
| `callback/string` | 150.7 | 108.6 | 1.39x |
| `callback/void` | 33.2 | 14.5 | 2.29x |
| `class/as_argument` | 6.6 | 2.8 | 2.36x |
| `class/get` | 6.6 | 2.8 | 2.36x |
| `class/new_close` | 27.7 | 19.2 | 1.44x |
| `class/option` | 21.9 | 3.7 | 5.92x |
| `class/point` | 24.3 | 6.3 | 3.86x |
| `class/result` | 7.7 | 4.2 | 1.83x |
| `class/static` | 7.0 | 2.8 | 2.50x |
| `class/string` | 54.2 | 43.6 | 1.24x |
| `class/void_arg` | 7.2 | 3.4 | 2.12x |
| `closure/i32_once` | 84.1 | 55.7 | 1.51x |
| `closure/i32_x100` | 33.3 | 17.4 | 1.91x |
| `closure/point` | 391.3 | 108.8 | 3.60x |
| `closure/string` | 320.6 | 199.5 | 1.61x |
| `custom/email` | 98.0 | 65.3 | 1.50x |
| `enum/data` | 69.8 | 46.4 | 1.50x |
| `enum/unit` | 7.4 | 3.6 | 2.06x |
| `option/i32_none` | 7.9 | 3.4 | 2.32x |
| `option/i32_some` | 31.6 | 3.6 | 8.78x |
| `option/point` | 66.2 | 43.9 | 1.51x |
| `option/string` | 93.7 | 63.1 | 1.48x |
| `primitive/add_f64` | 6.5 | 2.6 | 2.50x |
| `primitive/add_i32` | 6.4 | 2.4 | 2.67x |
| `primitive/bool` | 7.0 | 3.0 | 2.33x |
| `primitive/eight_args` | 8.5 | 6.0 | 1.42x |
| `primitive/f32` | 6.4 | 2.8 | 2.29x |
| `primitive/i64` | 6.4 | 2.3 | 2.78x |
| `primitive/i8` | 6.4 | 2.8 | 2.29x |
| `primitive/noop` | 6.3 | 2.2 | 2.86x |
| `primitive/u16` | 6.8 | 2.8 | 2.43x |
| `record/direct_echo` | 241.9 | 15.4 | 15.71x |
| `record/direct_two_args` | 463.5 | 25.9 | 17.90x |
| `record/encoded_echo` | 144.2 | 99.1 | 1.46x |
| `record/encoded_mut_method` | 176.6 | 155.2 | 1.14x |
| `record/method` | 210.0 | 12.2 | 17.21x |
| `record/mut_method` | 193.3 | 21.7 | 8.91x |
| `record/static_method` | 23.7 | 6.2 | 3.82x |
| `result/i32_err` | 674.3 | 320.2 | 2.11x |
| `result/i32_ok` | 7.9 | 4.0 | 1.98x |
| `result/point_ok` | 24.6 | 12.9 | 1.91x |
| `result/string_ok` | 49.5 | 41.6 | 1.19x |
| `result/void_ok` | 7.3 | 3.4 | 2.15x |
| `rust_trait/i32` | 7.9 | 4.2 | 1.88x |
| `rust_trait/point` | 255.3 | 18.1 | 14.10x |
| `rust_trait/string` | 93.0 | 59.0 | 1.58x |
| `stream/i32_batch_x512` | 411.9 | 411.3 | 1.00x (tie) |
| `stream/i32_callback_x512` | 578.6 | 639.3 | 0.91x (tie) |
| `stream/i32_pop_one` | 482.6 | 458.4 | 1.05x |
| `stream/message_batch_x512` | 448.9 | 472.2 | 0.95x (tie) |
| `stream/point_batch_x512` | 413.1 | 417.1 | 0.99x (tie) |
| `string/echo_1k` | 274.2 | 185.8 | 1.48x |
| `string/echo_5` | 102.9 | 58.3 | 1.77x |
| `string/echo_unicode` | 115.4 | 101.2 | 1.14x (tie) |
| `string/input_5` | 32.6 | 14.2 | 2.30x |
| `string/output_1k` | 187.5 | 137.6 | 1.36x |
| `vec/f64_input_1k` | 31.6 | 11.9 | 2.66x |
| `vec/i32_echo_10k` | 6115.8 | 3091.6 | 1.98x |
| `vec/i32_echo_16` | 95.8 | 40.1 | 2.39x |
| `vec/i32_input_10k` | 31.9 | 12.3 | 2.59x |
| `vec/i32_input_16` | 31.9 | 11.9 | 2.68x |
| `vec/map_8` | 782.0 | 730.9 | 1.07x (tie) |
| `vec/nested_3x4` | 188.6 | 180.9 | 1.04x (tie) |
| `vec/points_100` | 650.4 | 556.6 | 1.17x (tie) |
| `vec/strings_4` | 235.2 | 177.0 | 1.33x |

The `stream/*` rows are dominated by the Rust producer, about 420 ns per item
without any Java: every push signals a condition variable, which on Linux is a
`futex` system call even when nobody is waiting.
