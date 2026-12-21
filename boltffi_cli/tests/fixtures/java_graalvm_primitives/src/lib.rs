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
pub fn echo_i16(value: i16) -> i16 {
    value
}

#[export]
pub fn echo_u16(value: u16) -> u16 {
    value
}

#[export]
pub fn echo_u32(value: u32) -> u32 {
    value
}

#[export]
pub fn echo_i64(value: i64) -> i64 {
    value
}

#[export]
pub fn echo_u64(value: u64) -> u64 {
    value
}

#[export]
pub fn echo_isize(value: isize) -> isize {
    value
}

#[export]
pub fn echo_usize(value: usize) -> usize {
    value
}

#[export]
pub fn echo_f32(value: f32) -> f32 {
    value
}

#[export]
pub fn echo_f64(value: f64) -> f64 {
    value
}

#[export]
pub fn refresh() {}
