boltffi::scaffolding!();

use boltffi::export;

#[export]
pub fn add_i32(left: i32, right: i32) -> i32 {
    left.wrapping_add(right)
}

#[export]
pub fn echo_bool(value: bool) -> bool {
    !value
}

#[export]
pub fn echo_i8(value: i8) -> i8 {
    value
}

#[export]
pub fn echo_u8(value: u8) -> u8 {
    value
}

#[export]
pub fn echo_i64(value: i64) -> i64 {
    value
}

#[export]
pub fn echo_f64(value: f64) -> f64 {
    value
}

#[export]
pub fn echo_string(value: String) -> String {
    value
}

#[export]
pub fn concat_strings(left: String, right: String) -> String {
    format!("{left}:{right}")
}

#[export]
pub fn echo_bytes(data: Vec<u8>) -> Vec<u8> {
    data
}

#[export]
pub fn refresh() {}
