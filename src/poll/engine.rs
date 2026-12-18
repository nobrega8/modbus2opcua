//! Polls one device: connect, read planned blocks, decode, publish to the store.
//! Failures stay inside the device task; reconnect uses bounded exponential backoff.

use super::plan::{plan_reads, ReadBlock};
use crate::mbmap::{decode, Area, MbMap};
use crate::store::{Connection, DeviceHandle};
use std::future::Future;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;
use tokio::time::{interval, sleep, timeout, MissedTickBehavior};
use tracing::{debug, info, warn};

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// Device answered with a Modbus exception: connection is fine.
    #[error("modbus exception: {0}")]
    Exception(String),
    #[error("timeout")]
    Timeout,
    /// Transport failure: the connection must be re-established.
    #[error("io: {0}")]
    Io(String),
}

impl ReadError {
    fn needs_reconnect(&self) -> bool {
        !matches!(self, ReadError::Exception(_))
    }
}

/// What the poller needs from a Modbus client. Words for bit areas are 0/1.
pub trait ModbusRead {
    fn read(&mut self, area: Area, start: u16, count: u16) -> impl Future<Output = Result<Vec<u16>, ReadError>> + Send;
}

/// Read every block once. Returns false if the connection should be dropped.
pub async fn poll_once<C: ModbusRead>(client: &mut C, map: &MbMap, blocks: &[ReadBlock], dev: &DeviceHandle) -> bool {
    let mut healthy = true;
    for b in blocks {
        let started = Instant::now();
        match client.read(b.area, b.start, b.count).await {
            Ok(words) if words.len() >= b.count as usize => {
                let now = SystemTime::now();
                dev.record_success(started.elapsed(), now);
                for &i in &b.members {
                    let r = &map.registers[i];
                    let off = (r.address - b.start) as usize;
                    match decode(r, &words[off..]) {
                        Ok(v) => dev.set_good(i, v, now),
                        Err(e) => {
                            warn!(device = %dev.name, register = %r.name, "decode failed: {e}");
                            dev.set_bad(i);
                        }
                    }
                }
            }
            other => {
                let err = match other {
                    Ok(w) => ReadError::Io(format!("short response: {} of {} words", w.len(), b.count)),
                    Err(e) => e,
                };
                warn!(device = %dev.name, area = ?b.area, start = b.start, count = b.count, "read failed: {err}");
                dev.record_error();
                for &i in &b.members {
                    dev.set_bad(i);
                }
                if err.needs_reconnect() {
                    healthy = false;
                    break; // remaining blocks would fail the same way; reconnect first
                }
            }
        }
    }
    healthy
}

pub struct TcpTarget {
    pub address: String,
    pub unit_id: u8,
    pub timeout: Duration,
}

/// Run until `shutdown` flips to true.
pub async fn run_tcp(map: MbMap, target: TcpTarget, poll: Duration, dev: DeviceHandle, mut shutdown: watch::Receiver<bool>) {
    let blocks = plan_reads(&map);
    let mut backoff = Duration::from_secs(1);
    const MAX_BACKOFF: Duration = Duration::from_secs(30);

    'outer: loop {
        if *shutdown.borrow() {
            break;
        }
        dev.set_connection(Connection::Connecting);
        let mut client = match connect(&target).await {
            Ok(c) => c,
            Err(e) => {
                warn!(device = %dev.name, address = %target.address, "connect failed: {e}; retry in {backoff:?}");
                dev.set_connection(Connection::Disconnected);
                dev.record_error();
                mark_all_bad(&map, &dev);
                tokio::select! {
                    _ = sleep(backoff) => {}
                    _ = shutdown.changed() => break 'outer,
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
        };
        info!(device = %dev.name, address = %target.address, "connected");
        dev.set_connection(Connection::Connected);
        backoff = Duration::from_secs(1);

        let mut tick = interval(poll);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay); // never overlap polls
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = shutdown.changed() => break 'outer,
            }
            if !poll_once(&mut client, &map, &blocks, &dev).await {
                dev.set_connection(Connection::Disconnected);
                debug!(device = %dev.name, "connection dropped, reconnecting");
                break;
            }
        }
    }
    info!(device = %dev.name, "poller stopped");
}

fn mark_all_bad(map: &MbMap, dev: &DeviceHandle) {
    for i in 0..map.registers.len() {
        dev.set_bad(i);
    }
}

struct TcpClient {
    ctx: tokio_modbus::client::Context,
    timeout: Duration,
}

async fn connect(t: &TcpTarget) -> Result<TcpClient, String> {
    let addr = timeout(t.timeout, tokio::net::lookup_host(&t.address))
        .await
        .map_err(|_| "address lookup timed out".to_string())?
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("address resolved to nothing")?;
    let ctx = timeout(t.timeout, tokio_modbus::client::tcp::connect_slave(addr, tokio_modbus::Slave(t.unit_id)))
        .await
        .map_err(|_| "connect timed out".to_string())?
        .map_err(|e| e.to_string())?;
    Ok(TcpClient { ctx, timeout: t.timeout })
}

impl ModbusRead for TcpClient {
    async fn read(&mut self, area: Area, start: u16, count: u16) -> Result<Vec<u16>, ReadError> {
        use tokio_modbus::client::Reader;
        let ctx = &mut self.ctx;
        let fut = async {
            Ok::<_, tokio_modbus::Error>(match area {
                Area::Coil => ctx.read_coils(start, count).await?.map(|v| v.into_iter().map(u16::from).collect()),
                Area::Discrete => ctx.read_discrete_inputs(start, count).await?.map(|v| v.into_iter().map(u16::from).collect()),
                Area::Input => ctx.read_input_registers(start, count).await?,
                Area::Holding => ctx.read_holding_registers(start, count).await?,
            })
        };
        match timeout(self.timeout, fut).await {
            Err(_) => Err(ReadError::Timeout),
            Ok(Err(e)) => Err(ReadError::Io(e.to_string())),
            Ok(Ok(Err(ex))) => Err(ReadError::Exception(format!("{ex:?}"))),
            Ok(Ok(Ok(words))) => Ok(words),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbmap::{parse_str, Value};
    use crate::store::Quality;
    use std::collections::HashMap;

    /// Fake device: a register file per area; addresses not present answer with `fail`.
    struct Fake {
        regs: HashMap<(Area, u16), u16>,
        fail: Option<fn() -> ReadError>,
        calls: usize,
    }

    impl ModbusRead for Fake {
        async fn read(&mut self, area: Area, start: u16, count: u16) -> Result<Vec<u16>, ReadError> {
            self.calls += 1;
            if let Some(f) = self.fail {
                return Err(f());
            }
            (start..start + count)
                .map(|a| self.regs.get(&(area, a)).copied().ok_or(ReadError::Exception("IllegalDataAddress".into())))
                .collect()
        }
    }

    fn setup() -> (MbMap, Vec<ReadBlock>, DeviceHandle) {
        let t = r#"{"mbmap":2,"vendor":"v","model":"m","registers":[
          {"name":"a","area":"input","address":0,"type":"uint16","scale":0.5},
          {"name":"b","area":"input","address":1,"type":"uint16"},
          {"name":"c","area":"holding","address":100,"type":"uint16"}]}"#;
        let map = parse_str(t).unwrap().0;
        let blocks = plan_reads(&map);
        let dev = DeviceHandle::new("d", map.registers.len());
        (map, blocks, dev)
    }

    fn fake(fail: Option<fn() -> ReadError>) -> Fake {
        let regs = [((Area::Input, 0), 10), ((Area::Input, 1), 20), ((Area::Holding, 100), 30)].into();
        Fake { regs, fail, calls: 0 }
    }

    #[tokio::test]
    async fn decodes_and_publishes_good_values() {
        let (map, blocks, dev) = setup();
        assert_eq!(blocks.len(), 2);
        assert!(poll_once(&mut fake(None), &map, &blocks, &dev).await);
        assert_eq!(dev.sample(0).unwrap().value, Some(Value::Float(5.0)));
        assert_eq!(dev.sample(1).unwrap().value, Some(Value::UInt(20)));
        assert_eq!(dev.sample(2).unwrap().quality, Quality::Good);
        assert_eq!(dev.diagnostics().consecutive_errors, 0);
    }

    #[tokio::test]
    async fn exception_isolated_to_its_block_and_connection_kept() {
        let (map, blocks, dev) = setup();
        let mut f = fake(None);
        f.regs.remove(&(Area::Holding, 100));
        assert!(poll_once(&mut f, &map, &blocks, &dev).await, "exception must not force a reconnect");
        assert_eq!(dev.sample(0).unwrap().quality, Quality::Good);
        assert_eq!(dev.sample(2).unwrap().quality, Quality::Bad);
        assert_eq!(dev.diagnostics().read_errors, 1);
    }

    #[tokio::test]
    async fn io_error_marks_bad_and_requests_reconnect() {
        let (map, blocks, dev) = setup();
        assert!(poll_once(&mut fake(None), &map, &blocks, &dev).await);
        let mut f = fake(Some(|| ReadError::Timeout));
        assert!(!poll_once(&mut f, &map, &blocks, &dev).await);
        assert_eq!(f.calls, 1, "stops after the first transport failure");
        let s = dev.sample(0).unwrap();
        assert_eq!((s.quality, s.value), (Quality::Bad, Some(Value::Float(5.0))));
    }
}
