//! Generates the Swift bindings: `cargo run -p patina-ffi --features bindgen --bin uniffi-bindgen -- generate ...`
//! (see `ios/build-core.sh`).

fn main() {
    uniffi::uniffi_bindgen_main()
}
