//! Shared latest-value store. Written by pollers, read by the OPC UA server.
//! Knows nothing about Modbus frames or OPC UA nodes.

use crate::mbmap::Value;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    /// Nothing read yet.
    Uninitialized,
    Good,
    /// The last read of this value failed (communication or decoding).
    Bad,
}

#[derive(Debug, Clone)]
pub struct Sample {
    pub value: Option<Value>,
    pub quality: Quality,
    /// Time of the last successful read.
    pub timestamp: Option<SystemTime>,
}

impl Sample {
    fn new() -> Self {
        Self { value: None, quality: Quality::Uninitialized, timestamp: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Debug, Clone)]
pub struct Diagnostics {
    pub connection: Connection,
    pub last_successful_read: Option<SystemTime>,
    pub read_errors: u64,
    pub consecutive_errors: u32,
    pub average_latency: Option<Duration>,
}

#[derive(Debug)]
pub struct DeviceState {
    pub samples: Vec<Sample>,
    pub diagnostics: Diagnostics,
}

/// Handle to one device's state; cheap to clone.
#[derive(Debug, Clone)]
pub struct DeviceHandle {
    pub name: Arc<str>,
    state: Arc<RwLock<DeviceState>>,
}

impl DeviceHandle {
    pub fn new(name: &str, registers: usize) -> Self {
        Self {
            name: name.into(),
            state: Arc::new(RwLock::new(DeviceState {
                samples: vec![Sample::new(); registers],
                diagnostics: Diagnostics {
                    connection: Connection::Connecting,
                    last_successful_read: None,
                    read_errors: 0,
                    consecutive_errors: 0,
                    average_latency: None,
                },
            })),
        }
    }

    pub fn sample(&self, index: usize) -> Option<Sample> {
        self.state.read().unwrap().samples.get(index).cloned()
    }

    pub fn diagnostics(&self) -> Diagnostics {
        self.state.read().unwrap().diagnostics.clone()
    }

    pub fn set_good(&self, index: usize, value: Value, at: SystemTime) {
        let mut s = self.state.write().unwrap();
        s.samples[index] = Sample { value: Some(value), quality: Quality::Good, timestamp: Some(at) };
    }

    /// Keep the last value (so clients can still see it) but flag it bad.
    pub fn set_bad(&self, index: usize) {
        let mut s = self.state.write().unwrap();
        s.samples[index].quality = Quality::Bad;
    }

    pub fn set_connection(&self, c: Connection) {
        self.state.write().unwrap().diagnostics.connection = c;
    }

    pub fn record_success(&self, latency: Duration, at: SystemTime) {
        let mut s = self.state.write().unwrap();
        let d = &mut s.diagnostics;
        d.last_successful_read = Some(at);
        d.consecutive_errors = 0;
        // Exponential moving average, weight 1/8.
        d.average_latency = Some(match d.average_latency {
            None => latency,
            Some(avg) => avg.mul_f64(0.875) + latency.mul_f64(0.125),
        });
    }

    pub fn record_error(&self) {
        let mut s = self.state.write().unwrap();
        s.diagnostics.read_errors += 1;
        s.diagnostics.consecutive_errors = s.diagnostics.consecutive_errors.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_keeps_last_value_and_counters_track_errors() {
        let h = DeviceHandle::new("d", 1);
        assert_eq!(h.sample(0).unwrap().quality, Quality::Uninitialized);
        h.set_good(0, Value::UInt(7), SystemTime::now());
        h.set_bad(0);
        let s = h.sample(0).unwrap();
        assert_eq!((s.quality, s.value), (Quality::Bad, Some(Value::UInt(7))));
        h.record_error();
        h.record_error();
        assert_eq!(h.diagnostics().consecutive_errors, 2);
        h.record_success(Duration::from_millis(8), SystemTime::now());
        let d = h.diagnostics();
        assert_eq!((d.consecutive_errors, d.read_errors), (0, 2));
        assert_eq!(d.average_latency, Some(Duration::from_millis(8)));
    }
}
