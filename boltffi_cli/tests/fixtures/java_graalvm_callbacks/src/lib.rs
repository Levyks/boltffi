boltffi::scaffolding!();

use boltffi::*;

#[repr(C)]
#[data]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[export]
pub trait ValueCallback: Send + Sync {
    fn compute(&self, value: i32) -> i32;
    fn label(&self, value: String) -> String;
    fn maybe(&self, value: i32) -> Option<i32>;
    fn transform(&self, point: Point) -> Point;
    fn values(&self, values: Vec<i32>) -> Vec<i32>;
}

#[export]
pub trait FallibleCallback: Send + Sync {
    fn compute(&self, value: i32) -> Result<i32, String>;
}

#[export]
pub fn invoke_callback(callback: impl ValueCallback, value: i32) -> i32 {
    callback.compute(value)
}

#[export]
pub fn invoke_callback_twice(callback: impl ValueCallback, left: i32, right: i32) -> i32 {
    callback.compute(left).wrapping_add(callback.compute(right))
}

#[export]
pub fn invoke_callback_label(callback: impl ValueCallback, value: String) -> String {
    callback.label(value)
}

#[export]
pub fn invoke_callback_maybe(callback: impl ValueCallback, value: i32) -> Option<i32> {
    callback.maybe(value)
}

#[export]
pub fn invoke_callback_point(callback: impl ValueCallback, point: Point) -> Point {
    callback.transform(point)
}

#[export]
pub fn invoke_callback_values(callback: impl ValueCallback, values: Vec<i32>) -> Vec<i32> {
    callback.values(values)
}

#[export]
pub fn invoke_callback_on_thread(callback: impl ValueCallback + 'static, value: i32) -> i32 {
    std::thread::spawn(move || callback.compute(value))
        .join()
        .unwrap_or(-1)
}

#[export]
pub fn invoke_fallible_callback(callback: impl FallibleCallback, value: i32) -> Result<i32, String> {
    callback.compute(value)
}

#[export]
#[allow(async_fn_in_trait)]
pub trait AsyncValueCallback: Send + Sync {
    async fn compute(&self, value: i32) -> i32;
    async fn echo(&self, value: String) -> String;
}

#[export]
pub async fn invoke_async_callback(callback: impl AsyncValueCallback, value: i32) -> i32 {
    callback.compute(value).await
}

#[export]
pub async fn invoke_async_callback_echo(
    callback: impl AsyncValueCallback,
    value: String,
) -> String {
    callback.echo(value).await
}

#[export]
#[allow(async_fn_in_trait)]
pub trait AsyncFallibleValueCallback: Send + Sync {
    async fn compute(&self, value: i32) -> Result<i32, String>;
}

#[export]
pub async fn invoke_async_fallible_callback(
    callback: impl AsyncFallibleValueCallback,
    value: i32,
) -> Result<i32, String> {
    callback.compute(value).await
}

#[export]
pub trait RustCallback: Send + Sync {
    fn compute(&self, value: i32) -> i32;
    fn label(&self, value: String) -> String;
    fn maybe(&self, value: i32) -> Option<i32>;
    fn transform(&self, point: Point) -> Point;
}

struct RustCallbackImpl {
    delta: i32,
}

impl RustCallback for RustCallbackImpl {
    fn compute(&self, value: i32) -> i32 {
        value.wrapping_add(self.delta)
    }

    fn label(&self, value: String) -> String {
        format!("{value}:{}", self.delta)
    }

    fn maybe(&self, value: i32) -> Option<i32> {
        (value > 0).then_some(value + self.delta)
    }

    fn transform(&self, point: Point) -> Point {
        Point {
            x: point.x + f64::from(self.delta),
            y: point.y - f64::from(self.delta),
        }
    }
}

#[export]
pub fn make_rust_callback(delta: i32) -> Box<dyn RustCallback> {
    Box::new(RustCallbackImpl { delta })
}

#[export]
pub fn apply_closure(callback: impl Fn(i32) -> i32, value: i32) -> i32 {
    callback(value)
}

#[export]
pub fn apply_void_closure(callback: impl Fn(i32), value: i32) {
    callback(value);
}

#[export]
pub fn apply_string_closure(callback: impl Fn(String) -> String, value: String) -> String {
    callback(value)
}

#[export]
pub fn apply_point_closure(callback: impl Fn(Point) -> Point, point: Point) -> Point {
    callback(point)
}

#[export]
pub fn apply_optional_closure(callback: impl Fn(i32) -> Option<i32>, value: i32) -> Option<i32> {
    callback(value)
}

#[export]
pub struct Counter {
    value: i32,
}

#[export]
impl Counter {
    pub fn new(value: i32) -> Self {
        Self { value }
    }

    pub fn get(&self) -> i32 {
        self.value
    }
}

#[export]
pub trait ClassCallback: Send + Sync {
    fn consume(&self, counter: Counter) -> i32;
    fn sum(&self, left: Counter, right: Counter) -> i32;
}

#[export]
pub fn invoke_class_callback(callback: impl ClassCallback) -> i32 {
    let counter = Counter::new(10);
    callback.consume(counter)
}

#[export]
pub fn invoke_class_callback_sum(callback: impl ClassCallback) -> i32 {
    let left = Counter::new(20);
    let right = Counter::new(22);
    callback.sum(left, right)
}

