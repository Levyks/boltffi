boltffi::scaffolding!();

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use boltffi::*;

#[repr(C)]
#[data]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[data(impl)]
impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn origin() -> Self {
        Self { x: 0.0, y: 0.0 }
    }

    pub fn distance(&self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    pub fn scale(&mut self, factor: f64) {
        self.x *= factor;
        self.y *= factor;
    }
}

#[data]
#[derive(Clone, Debug, PartialEq)]
pub struct MutableProfile {
    pub name: String,
    pub count: u32,
}

#[data(impl)]
impl MutableProfile {
    pub fn new(name: String) -> Self {
        Self { name, count: 0 }
    }

    pub fn rename(&mut self, name: String) {
        self.name = name;
        self.count += 1;
    }
}

#[data]
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub samples: Vec<i32>,
    pub marker: Option<i32>,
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
pub fn bytes_sum(data: Vec<u8>) -> u32 {
    data.iter().map(|&byte| u32::from(byte)).sum()
}

#[export]
pub fn echo_i32_vec(values: Vec<i32>) -> Vec<i32> {
    values.into_iter().map(|value| value.wrapping_mul(2)).collect()
}

#[export]
pub fn echo_hash_map(values: HashMap<String, Vec<i32>>) -> HashMap<String, Vec<i32>> {
    values
}

#[export]
pub fn echo_point(point: Point) -> Point {
    point
}

#[export]
pub fn point_sum(left: Point, right: Point) -> Point {
    Point::new(left.x + right.x, left.y + right.y)
}

#[export]
pub fn echo_profile(profile: Profile) -> Profile {
    profile
}

#[export]
pub fn optional_i32(value: Option<i32>) -> Option<i32> {
    value
}

#[export]
pub fn optional_f64(value: Option<f64>) -> Option<f64> {
    value.map(|number| number * 2.0)
}

#[export]
pub fn optional_bool(value: Option<bool>) -> Option<bool> {
    value
}

#[export]
pub fn optional_string(value: Option<String>) -> Option<String> {
    value.map(|text| text.to_uppercase())
}

#[export]
pub fn safe_divide(left: i32, right: i32) -> Result<i32, String> {
    if right == 0 {
        Err("division by zero".to_owned())
    } else {
        Ok(left / right)
    }
}

#[export]
pub fn parse_point(value: String) -> Result<Point, String> {
    let parts = value.split(',').collect::<Vec<_>>();
    if parts.len() != 2 {
        return Err("expected x,y".to_owned());
    }
    let x = parts[0].trim().parse::<f64>().map_err(|_| "bad x".to_owned())?;
    let y = parts[1].trim().parse::<f64>().map_err(|_| "bad y".to_owned())?;
    Ok(Point::new(x, y))
}

#[export]
pub fn fallible_void(value: i32) -> Result<(), String> {
    if value < 0 {
        Err("negative".to_owned())
    } else {
        Ok(())
    }
}

#[repr(u8)]
#[data]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Fast = 1,
    Slow = 2,
    Stopped = 3,
}

#[data(impl)]
impl Mode {
    pub fn fast() -> Self {
        Mode::Fast
    }

    pub fn code(&self) -> u8 {
        match self {
            Mode::Fast => 1,
            Mode::Slow => 2,
            Mode::Stopped => 3,
        }
    }
}

#[export]
pub fn echo_mode(mode: Mode) -> Mode {
    mode
}

#[export]
pub fn mode_code(mode: Mode) -> u8 {
    match mode {
        Mode::Fast => 1,
        Mode::Slow => 2,
        Mode::Stopped => 3,
    }
}

#[data]
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Circle { radius: f64 },
    Rectangle { width: f64, height: f64 },
    Empty,
}

#[data(impl)]
impl Shape {
    pub fn circle(radius: f64) -> Self {
        Shape::Circle { radius }
    }

    pub fn area(&self) -> f64 {
        match self {
            Shape::Circle { radius } => std::f64::consts::PI * radius * radius,
            Shape::Rectangle { width, height } => width * height,
            Shape::Empty => 0.0,
        }
    }
}

#[export]
pub fn echo_shape(shape: Shape) -> Shape {
    shape
}

#[export]
pub struct Counter {
    value: Mutex<i32>,
}

#[export]
impl Counter {
    pub fn new(initial: i32) -> Self {
        Self {
            value: Mutex::new(initial),
        }
    }

    pub fn get(&self) -> i32 {
        *self.value.lock().unwrap()
    }

    pub fn increment(&self) {
        *self.value.lock().unwrap() += 1;
    }

    pub fn add(&self, amount: i32) {
        *self.value.lock().unwrap() += amount;
    }

    pub fn maybe_double(&self) -> Option<i32> {
        let value = *self.value.lock().unwrap();
        (value != 0).then_some(value * 2)
    }

    pub fn try_get_positive(&self) -> Result<i32, String> {
        let value = *self.value.lock().unwrap();
        if value > 0 {
            Ok(value)
        } else {
            Err("not positive".to_owned())
        }
    }

    pub fn as_point(&self) -> Point {
        Point::new(f64::from(*self.value.lock().unwrap()), 0.0)
    }
}

pub struct Email(String);

impl Email {
    pub fn new(value: &str) -> Result<Self, String> {
        if value.contains('@') {
            Ok(Self(value.to_owned()))
        } else {
            Err(format!("invalid email: {value}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[custom_ffi]
impl CustomFfiConvertible for Email {
    type FfiRepr = String;
    type Error = String;

    fn into_ffi(&self) -> String {
        self.0.clone()
    }

    fn try_from_ffi(repr: String) -> Result<Self, String> {
        Email::new(&repr)
    }
}

#[export]
pub fn echo_email(email: Email) -> Email {
    email
}

#[export]
pub fn echo_duration(value: Duration) -> Duration {
    value
}

#[export]
pub fn make_duration(seconds: u64, nanos: u32) -> Duration {
    Duration::new(seconds, nanos)
}

#[export]
pub fn duration_millis(value: Duration) -> u64 {
    value.as_millis() as u64
}

#[export]
pub fn echo_system_time(value: SystemTime) -> SystemTime {
    value
}

#[export]
pub fn system_time_millis(value: SystemTime) -> u64 {
    value.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

#[export]
pub const SHAPE_ANSWER: i32 = 42;

#[export]
pub const SHAPE_LABEL: &str = "shapes";
