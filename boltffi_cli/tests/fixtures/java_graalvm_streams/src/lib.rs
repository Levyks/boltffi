boltffi::scaffolding!();

use std::sync::Arc;

use boltffi::*;

#[data]
#[derive(Clone, Debug, PartialEq)]
pub struct StreamMessage {
    pub text: String,
    pub values: Vec<i32>,
}

#[repr(C)]
#[data]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamPoint {
    pub x: f64,
    pub y: f64,
}

#[export]
pub struct EventBus {
    ints: StreamProducer<i32>,
    messages: StreamProducer<StreamMessage>,
    points: StreamProducer<StreamPoint>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

#[export]
impl EventBus {
    pub fn new() -> Self {
        Self {
            ints: StreamProducer::new(256),
            messages: StreamProducer::new(64),
            points: StreamProducer::new(64),
        }
    }

    pub fn emit(&self, value: i32) {
        self.ints.push(value);
    }

    pub fn emit_message(&self, message: StreamMessage) {
        self.messages.push(message);
    }

    pub fn emit_point(&self, point: StreamPoint) {
        self.points.push(point);
    }

    #[ffi_stream(item = i32)]
    pub fn values(&self) -> Arc<EventSubscription<i32>> {
        self.ints.subscribe()
    }

    #[ffi_stream(item = i32, mode = "callback")]
    pub fn values_callback(&self) -> Arc<EventSubscription<i32>> {
        self.ints.subscribe()
    }

    #[ffi_stream(item = i32, mode = "batch")]
    pub fn values_batch(&self) -> Arc<EventSubscription<i32>> {
        self.ints.subscribe()
    }

    #[ffi_stream(item = StreamMessage)]
    pub fn messages(&self) -> Arc<EventSubscription<StreamMessage>> {
        self.messages.subscribe()
    }

    #[ffi_stream(item = StreamPoint)]
    pub fn points(&self) -> Arc<EventSubscription<StreamPoint>> {
        self.points.subscribe()
    }
}
