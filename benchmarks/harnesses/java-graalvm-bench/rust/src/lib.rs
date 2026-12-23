//! One export per FFI shape BoltFFI can move between Java and Rust. Bodies are
//! as small as possible so the benchmark measures the crossing, not the work.

boltffi::scaffolding!();

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use boltffi::*;

// ---- primitives ----

#[export]
pub fn noop() {}

#[export]
pub fn add_i32(left: i32, right: i32) -> i32 {
    left.wrapping_add(right)
}

#[export]
pub fn echo_bool(value: bool) -> bool {
    value
}

#[export]
pub fn echo_i8(value: i8) -> i8 {
    value
}

#[export]
pub fn echo_u16(value: u16) -> u16 {
    value
}

#[export]
pub fn echo_i64(value: i64) -> i64 {
    value
}

#[export]
pub fn echo_f32(value: f32) -> f32 {
    value
}

#[export]
pub fn add_f64(left: f64, right: f64) -> f64 {
    left + right
}

#[export]
pub fn mix_eight(a: i32, b: i64, c: f64, d: bool, e: i32, f: i64, g: f64, h: i16) -> f64 {
    a as f64 + b as f64 + c + d as i32 as f64 + e as f64 + f as f64 + g + h as f64
}

// ---- strings and bytes ----

#[export]
pub fn echo_string(value: String) -> String {
    value
}

#[export]
pub fn string_length(value: &str) -> u32 {
    value.len() as u32
}

#[export]
pub fn make_string(length: u32) -> String {
    "x".repeat(length as usize)
}

#[export]
pub fn echo_bytes(data: Vec<u8>) -> Vec<u8> {
    data
}

#[export]
pub fn bytes_length(data: &[u8]) -> u32 {
    data.len() as u32
}

#[export]
pub fn make_bytes(length: u32) -> Vec<u8> {
    vec![7; length as usize]
}

// ---- vectors and collections ----

#[export]
pub fn echo_i32_vec(values: Vec<i32>) -> Vec<i32> {
    values
}

#[export]
pub fn first_i32(values: &[i32]) -> i32 {
    values.first().copied().unwrap_or(0)
}

#[export]
pub fn first_f64(values: &[f64]) -> f64 {
    values.first().copied().unwrap_or(0.0)
}

#[export]
pub fn echo_string_vec(values: Vec<String>) -> Vec<String> {
    values
}

#[export]
pub fn echo_nested_vec(values: Vec<Vec<i32>>) -> Vec<Vec<i32>> {
    values
}

#[export]
pub fn echo_map(values: HashMap<String, i32>) -> HashMap<String, i32> {
    values
}

#[export]
pub fn echo_points(points: Vec<Point>) -> Vec<Point> {
    points
}

// ---- records ----

#[repr(C)]
#[data]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[data(impl)]
impl Point {
    pub fn origin() -> Self {
        Self { x: 0.0, y: 0.0 }
    }

    pub fn length_squared(&self) -> f64 {
        self.x * self.x + self.y * self.y
    }

    pub fn scale(&mut self, factor: f64) {
        self.x *= factor;
        self.y *= factor;
    }
}

#[data]
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub samples: Vec<i32>,
    pub marker: Option<i32>,
    pub location: Point,
}

#[data(impl)]
impl Profile {
    pub fn rename(&mut self, name: String) {
        self.name = name;
    }
}

#[export]
pub fn echo_point(point: Point) -> Point {
    point
}

#[export]
pub fn add_points(left: Point, right: Point) -> Point {
    Point {
        x: left.x + right.x,
        y: left.y + right.y,
    }
}

#[export]
pub fn echo_profile(profile: Profile) -> Profile {
    profile
}

// ---- enums ----

#[repr(u8)]
#[data]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Fast = 1,
    Slow = 2,
}

#[data]
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Circle { radius: f64 },
    Label { text: String },
    Empty,
}

#[export]
pub fn echo_mode(mode: Mode) -> Mode {
    mode
}

#[export]
pub fn echo_shape(shape: Shape) -> Shape {
    shape
}

// ---- options and results ----

#[export]
pub fn echo_optional_i32(value: Option<i32>) -> Option<i32> {
    value
}

#[export]
pub fn echo_optional_string(value: Option<String>) -> Option<String> {
    value
}

#[export]
pub fn echo_optional_point(value: Option<Point>) -> Option<Point> {
    value
}

#[error]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MathError {
    DivisionByZero,
    Overflow,
}

#[export]
pub fn divide(left: i32, right: i32) -> Result<i32, MathError> {
    if right == 0 {
        Err(MathError::DivisionByZero)
    } else {
        Ok(left / right)
    }
}

#[export]
pub fn check_positive(value: i32) -> Result<(), String> {
    if value < 0 {
        Err("negative".to_owned())
    } else {
        Ok(())
    }
}

#[export]
pub fn describe(value: i32) -> Result<String, String> {
    if value < 0 {
        Err("negative".to_owned())
    } else {
        Ok("positive".to_owned())
    }
}

#[export]
pub fn try_point(value: f64) -> Result<Point, String> {
    Ok(Point { x: value, y: value })
}

// ---- builtins, custom types and constants ----

#[export]
pub fn echo_duration(value: Duration) -> Duration {
    value
}

#[export]
pub fn echo_system_time(value: SystemTime) -> SystemTime {
    value
}

pub struct Email(String);

#[custom_ffi]
impl CustomFfiConvertible for Email {
    type FfiRepr = String;
    type Error = String;

    fn into_ffi(&self) -> String {
        self.0.clone()
    }

    fn try_from_ffi(repr: String) -> Result<Self, String> {
        Ok(Self(repr))
    }
}

#[export]
pub fn echo_email(email: Email) -> Email {
    email
}

// ---- classes ----

#[export]
pub struct Counter {
    value: AtomicI32,
    name: Mutex<String>,
}

#[export]
impl Counter {
    pub fn new(initial: i32) -> Self {
        Self {
            value: AtomicI32::new(initial),
            name: Mutex::new("counter".to_owned()),
        }
    }

    pub fn get(&self) -> i32 {
        self.value.load(Ordering::Relaxed)
    }

    pub fn add(&self, amount: i32) {
        self.value.fetch_add(amount, Ordering::Relaxed);
    }

    pub fn name(&self) -> String {
        self.name.lock().unwrap().clone()
    }

    pub fn position(&self) -> Point {
        Point { x: 1.0, y: 2.0 }
    }

    pub fn maybe(&self) -> Option<i32> {
        Some(self.get())
    }

    pub fn try_get(&self) -> Result<i32, String> {
        Ok(self.get())
    }

    pub async fn async_get(&self) -> i32 {
        self.get()
    }

    pub fn accepts(value: i32) -> bool {
        value > 0
    }
}

#[export]
pub fn read_counter(counter: &Counter) -> i32 {
    counter.get()
}

// ---- closures ----

#[export]
pub fn apply_closure(callback: impl Fn(i32) -> i32, value: i32) -> i32 {
    callback(value)
}

#[export]
pub fn apply_closure_repeated(callback: impl Fn(i32) -> i32, count: i32) -> i32 {
    (0..count).fold(0, |total, value| total.wrapping_add(callback(value)))
}

#[export]
pub fn apply_string_closure(callback: impl Fn(String) -> String, value: String) -> String {
    callback(value)
}

#[export]
pub fn apply_point_closure(callback: impl Fn(Point) -> Point, point: Point) -> Point {
    callback(point)
}

// ---- callback traits ----

#[export]
pub trait Handler: Send + Sync {
    fn compute(&self, value: i32) -> i32;
    fn notify(&self, value: i64);
    fn label(&self, value: String) -> String;
    fn maybe(&self, value: i32) -> Option<i32>;
    fn transform(&self, point: Point) -> Point;
    fn values(&self, values: Vec<i32>) -> Vec<i32>;
    fn checked(&self, value: i32) -> Result<i32, String>;
}

#[export]
pub struct Dispatcher {
    handler: Arc<dyn Handler>,
}

#[export]
impl Dispatcher {
    pub fn new(handler: Arc<dyn Handler>) -> Self {
        Self { handler }
    }

    pub fn compute(&self, count: i32) -> i32 {
        (0..count).fold(0i32, |total, value| {
            total.wrapping_add(self.handler.compute(value))
        })
    }

    pub fn notify(&self, count: i32) {
        for value in 0..count {
            self.handler.notify(value as i64);
        }
    }

    pub fn label(&self, count: i32) -> u32 {
        (0..count)
            .map(|_| self.handler.label("hello".to_owned()).len() as u32)
            .sum()
    }

    pub fn maybe(&self, count: i32) -> i32 {
        (0..count)
            .filter_map(|value| self.handler.maybe(value))
            .fold(0, i32::wrapping_add)
    }

    pub fn transform(&self, count: i32) -> f64 {
        (0..count)
            .map(|value| {
                let x = value as f64;
                self.handler.transform(Point { x, y: x }).x
            })
            .sum()
    }

    pub fn values(&self, count: i32) -> u32 {
        (0..count)
            .map(|_| self.handler.values(vec![1; 16]).len() as u32)
            .sum()
    }

    pub fn checked(&self, count: i32) -> i32 {
        (0..count)
            .filter_map(|value| self.handler.checked(value).ok())
            .fold(0, i32::wrapping_add)
    }

    /// Runs the whole loop on one Rust-owned thread.
    pub fn compute_on_thread(&self, count: i32) -> i32 {
        let handler = Arc::clone(&self.handler);
        std::thread::spawn(move || {
            (0..count).fold(0i32, |total, value| {
                total.wrapping_add(handler.compute(value))
            })
        })
        .join()
        .unwrap()
    }

    /// Calls back from a Rust thread that then stays alive forever.
    pub fn compute_then_park(&self, value: i32) -> i32 {
        let handler = Arc::clone(&self.handler);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            sender.send(handler.compute(value)).unwrap();
            loop {
                std::thread::park();
            }
        });
        receiver.recv().unwrap()
    }
}

#[export]
pub fn invoke_handler(handler: impl Handler, value: i32) -> i32 {
    handler.compute(value)
}

#[export]
pub trait Transformer: Send + Sync {
    fn compute(&self, value: i32) -> i32;
    fn label(&self, value: String) -> String;
    fn transform(&self, point: Point) -> Point;
}

struct RustTransformer;

impl Transformer for RustTransformer {
    fn compute(&self, value: i32) -> i32 {
        value.wrapping_add(1)
    }

    fn label(&self, value: String) -> String {
        value
    }

    fn transform(&self, point: Point) -> Point {
        point
    }
}

#[export]
pub fn make_transformer() -> Box<dyn Transformer> {
    Box::new(RustTransformer)
}

#[export]
#[allow(async_fn_in_trait)]
pub trait AsyncHandler: Send + Sync {
    async fn compute(&self, value: i32) -> i32;
    async fn echo(&self, value: String) -> String;
}

#[export]
pub async fn invoke_async_handler(handler: impl AsyncHandler, value: i32) -> i32 {
    handler.compute(value).await
}

#[export]
pub async fn invoke_async_handler_echo(handler: impl AsyncHandler, value: String) -> String {
    handler.echo(value).await
}

// ---- async ----

#[export]
pub async fn async_add(left: i32, right: i32) -> i32 {
    left.wrapping_add(right)
}

#[export]
pub async fn async_echo(value: String) -> String {
    value
}

#[export]
pub async fn async_point(value: Point) -> Point {
    value
}

#[export]
pub async fn async_divide(left: i32, right: i32) -> Result<i32, MathError> {
    divide(left, right)
}

struct WakeFromThread {
    woken: Arc<AtomicBool>,
    spawned: bool,
}

impl Future for WakeFromThread {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.woken.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        if !self.spawned {
            self.spawned = true;
            let woken = Arc::clone(&self.woken);
            let waker = cx.waker().clone();
            std::thread::spawn(move || {
                woken.store(true, Ordering::Release);
                waker.wake();
            });
        }
        Poll::Pending
    }
}

/// Suspends once and is woken from a fresh Rust thread.
#[export]
pub async fn async_wake(value: i32) -> i32 {
    WakeFromThread {
        woken: Arc::new(AtomicBool::new(false)),
        spawned: false,
    }
    .await;
    value
}

// ---- streams ----

#[data]
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub text: String,
    pub value: i32,
}

#[export]
pub struct EventBus {
    ints: StreamProducer<i32>,
    points: StreamProducer<Point>,
    messages: StreamProducer<Message>,
}

#[export]
impl EventBus {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            ints: StreamProducer::new(1024),
            points: StreamProducer::new(1024),
            messages: StreamProducer::new(1024),
        }
    }

    pub fn emit_ints(&self, count: i32) {
        for value in 0..count {
            self.ints.push(value);
        }
    }

    pub fn emit_points(&self, count: i32) {
        for value in 0..count {
            let x = value as f64;
            self.points.push(Point { x, y: x });
        }
    }

    pub fn emit_messages(&self, count: i32) {
        for value in 0..count {
            self.messages.push(Message {
                text: "event".to_owned(),
                value,
            });
        }
    }

    #[ffi_stream(item = i32, mode = "batch")]
    pub fn ints(&self) -> Arc<EventSubscription<i32>> {
        self.ints.subscribe()
    }

    #[ffi_stream(item = i32, mode = "callback")]
    pub fn ints_callback(&self) -> Arc<EventSubscription<i32>> {
        self.ints.subscribe()
    }

    #[ffi_stream(item = i32)]
    pub fn ints_async(&self) -> Arc<EventSubscription<i32>> {
        self.ints.subscribe()
    }

    #[ffi_stream(item = Point, mode = "batch")]
    pub fn points(&self) -> Arc<EventSubscription<Point>> {
        self.points.subscribe()
    }

    #[ffi_stream(item = Message, mode = "batch")]
    pub fn messages(&self) -> Arc<EventSubscription<Message>> {
        self.messages.subscribe()
    }
}
