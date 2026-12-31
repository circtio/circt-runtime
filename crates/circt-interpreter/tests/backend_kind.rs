#[cfg(not(target_arch = "wasm32"))]
#[test]
fn interpreter_identity_has_the_native_c_signature() {
    let identify: extern "C" fn() -> u32 = ir_interpreter::sim_backend_kind;
    assert_eq!(identify(), 1);
}
