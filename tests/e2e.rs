//! End to end: fake Modbus TCP device -> gateway binary -> OPC UA client.

use opcua::client::{ClientBuilder, IdentityToken};
use opcua::crypto::SecurityPolicy;
use opcua::types::{
    MessageSecurityMode, NodeId, ReadValueId, StatusCode, TimestampsToReturn, UserTokenPolicy, Variant,
};
use std::collections::HashMap;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const MAP: &str = r#"{
  "mbmap": 2, "vendor": "Test", "model": "T-1",
  "registers": [
    {"name": "Voltage", "group": "Measurements", "area": "input", "address": 0, "type": "float32", "unit": "V"},
    {"name": "Energy", "group": "Energy", "area": "holding", "address": 256, "type": "uint32", "scale": 0.01, "word_order": "little"},
    {"name": "Serial", "area": "holding", "address": 1024, "type": "string", "length": 2},
    {"name": "Relay", "area": "coil", "address": 0, "type": "bool", "access": "RW"}
  ]
}"#;

type Regs = Arc<Mutex<HashMap<(u8, u16), u16>>>; // (function, address) -> word

/// Minimal Modbus TCP responder for FC01/03/04.
async fn serve_modbus(listener: TcpListener, regs: Regs) {
    loop {
        let Ok((mut sock, _)) = listener.accept().await else { return };
        let regs = regs.clone();
        tokio::spawn(async move {
            loop {
                let mut h = [0u8; 12];
                if sock.read_exact(&mut h).await.is_err() {
                    return;
                }
                let (fc, addr, qty) = (h[7], u16::from_be_bytes([h[8], h[9]]), u16::from_be_bytes([h[10], h[11]]));
                let words: Option<Vec<u16>> = (addr..addr + qty)
                    .map(|a| regs.lock().unwrap().get(&(fc, a)).copied())
                    .collect();
                let mut pdu = vec![];
                match words {
                    None => pdu.extend([fc | 0x80, 2]),
                    Some(w) if fc == 1 => {
                        let mut bytes = vec![0u8; (qty as usize).div_ceil(8)];
                        for (i, v) in w.iter().enumerate() {
                            if *v != 0 {
                                bytes[i / 8] |= 1 << (i % 8);
                            }
                        }
                        pdu.extend([fc, bytes.len() as u8]);
                        pdu.extend(bytes);
                    }
                    Some(w) => {
                        pdu.extend([fc, (w.len() * 2) as u8]);
                        for v in w {
                            pdu.extend(v.to_be_bytes());
                        }
                    }
                }
                let mut resp = vec![h[0], h[1], 0, 0];
                resp.extend(((pdu.len() + 1) as u16).to_be_bytes());
                resp.push(h[6]);
                resp.extend(pdu);
                if sock.write_all(&resp).await.is_err() {
                    return;
                }
            }
        });
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Gateway(Child);
impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_gateway(dir: &std::path::Path, modbus_port: u16, opcua_port: u16) -> Gateway {
    std::fs::write(dir.join("m.mbmap.json"), MAP).unwrap();
    std::fs::write(
        dir.join("gateway.toml"),
        format!(
            r#"[server]
endpoint = "opc.tcp://127.0.0.1:{opcua_port}"
allow_insecure_none = true
[[devices]]
name = "T1"
map = "m.mbmap.json"
transport = "tcp"
address = "127.0.0.1:{modbus_port}"
poll_interval_ms = 100
timeout_ms = 500
"#
        ),
    )
    .unwrap();
    Gateway(
        Command::new(env!("CARGO_BIN_EXE_modbus-opcua"))
            .current_dir(dir)
            .args(["--config", "gateway.toml"])
            .spawn()
            .unwrap(),
    )
}

async fn connect(port: u16) -> std::sync::Arc<opcua::client::Session> {
    let mut client = ClientBuilder::new()
        .application_name("e2e")
        .application_uri("urn:e2e")
        .create_sample_keypair(true)
        .trust_server_certs(true)
        .pki_dir(std::env::temp_dir().join(format!("e2e-client-pki-{port}")))
        .session_retry_limit(0)
        .client()
        .unwrap();
    let url = format!("opc.tcp://127.0.0.1:{port}/");
    let ep = (
        url.as_str(),
        SecurityPolicy::None.to_str(),
        MessageSecurityMode::None,
        UserTokenPolicy::anonymous(),
    );
    for _ in 0..60 {
        if let Ok((session, ev)) = client.connect_to_matching_endpoint(ep.clone(), IdentityToken::Anonymous).await {
            ev.spawn();
            if tokio::time::timeout(Duration::from_secs(5), session.wait_for_connection()).await.is_ok() {
                return session;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("could not connect to gateway");
}

async fn read(s: &opcua::client::Session, ns: u16, id: &str) -> (Variant, StatusCode) {
    let r = s
        .read(&[ReadValueId::from(NodeId::new(ns, id.to_string()))], TimestampsToReturn::Both, 0.0)
        .await
        .unwrap();
    let dv = &r[0];
    (dv.value.clone().unwrap_or(Variant::Empty), dv.status.unwrap_or(StatusCode::Good))
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_decoded_modbus_values_through_opcua() {
    let regs: Regs = Arc::new(Mutex::new(HashMap::new()));
    {
        let mut r = regs.lock().unwrap();
        let v = 230.5f32.to_bits();
        r.insert((4, 0), (v >> 16) as u16);
        r.insert((4, 1), v as u16);
        // 123456 = 0x0001_E240, word order little -> low word first.
        r.insert((3, 256), 0xE240);
        r.insert((3, 257), 0x0001);
        r.insert((3, 1024), 0x4142);
        r.insert((3, 1025), 0x4300);
        r.insert((1, 0), 1);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let modbus_port = listener.local_addr().unwrap().port();
    tokio::spawn(serve_modbus(listener, regs.clone()));

    let dir = std::env::temp_dir().join(format!("modbus-opcua-e2e-{modbus_port}"));
    std::fs::create_dir_all(&dir).unwrap();
    let opcua_port = free_port();
    let _gw = start_gateway(&dir, modbus_port, opcua_port);

    let session = connect(opcua_port).await;
    let ns = session
        .read_namespace_array()
        .await
        .unwrap()
        .get_index("urn:modbus-opcua:gateway")
        .expect("gateway namespace");
    tokio::time::sleep(Duration::from_millis(600)).await; // let the poller run

    let (v, st) = read(&session, ns, "Devices/T1/Measurements/Voltage").await;
    assert_eq!((v, st), (Variant::Double(230.5), StatusCode::Good));
    let (v, _) = read(&session, ns, "Devices/T1/Energy/Energy").await;
    assert_eq!(v, Variant::Double(1234.56));
    let (v, _) = read(&session, ns, "Devices/T1/Registers/Serial").await;
    assert_eq!(v, Variant::String("ABC".into()));
    let (v, _) = read(&session, ns, "Devices/T1/Registers/Relay").await;
    assert_eq!(v, Variant::Boolean(true));
    let (v, _) = read(&session, ns, "Devices/T1/Diagnostics/ConnectionStatus").await;
    assert_eq!(v, Variant::String("Connected".into()));
    let (v, _) = read(&session, ns, "Gateway/DevicesOnline").await;
    assert_eq!(v, Variant::UInt32(1));

    // A register the device stops serving turns Bad while the rest stays Good.
    regs.lock().unwrap().remove(&(3, 256));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, st) = read(&session, ns, "Devices/T1/Energy/Energy").await;
    assert_eq!(st, StatusCode::BadCommunicationError);
    let (_, st) = read(&session, ns, "Devices/T1/Measurements/Voltage").await;
    assert_eq!(st, StatusCode::Good);
}
