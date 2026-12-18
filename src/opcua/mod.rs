//! OPC UA server: builds the address space from MBMap definitions and serves values
//! from the shared store. Knows nothing about Modbus.
//!
//! NodeIds (namespace `urn:modbus-opcua:gateway`, string identifiers):
//!   `Gateway`, `Gateway/<Diag>`
//!   `Devices`, `Devices/<device>`, `Devices/<device>/<group>`, `Devices/<device>/<group>/<register>`
//!   `Devices/<device>/Diagnostics/<Diag>`
//! They derive only from configured device names and map group/register names, so they
//! survive restarts and unrelated config changes. Registers without a group go in
//! `Registers`; a repeated name inside one group gets `#<n>` appended (n = register index).

mod values;

use crate::mbmap::{MbMap, Register};
use crate::store::{Connection, DeviceHandle, Quality};
use opcua::server::address_space::{AccessLevel, ObjectBuilder, VariableBuilder};
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{simple_node_manager, SimpleNodeManager};
use opcua::server::{ServerBuilder, ServerEndpoint, ServerHandle, ANONYMOUS_USER_TOKEN_ID};
use opcua::types::{
    DataTypeId, DataValue, DateTime, NodeId, ObjectId, StatusCode, UAString, Variant, MessageSecurityMode,
};
use opcua::crypto::SecurityPolicy;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

pub const NAMESPACE_URI: &str = "urn:modbus-opcua:gateway";

pub struct DeviceSpec {
    pub handle: DeviceHandle,
    pub map: Arc<MbMap>,
}

pub struct ServerSettings {
    pub host: String,
    pub port: u16,
}

/// Parse `opc.tcp://host:port[/path]`.
pub fn parse_endpoint(endpoint: &str) -> Result<ServerSettings, String> {
    let rest = endpoint.strip_prefix("opc.tcp://").ok_or("endpoint must start with opc.tcp://")?;
    let authority = rest.split('/').next().unwrap_or_default();
    let (host, port) = authority.rsplit_once(':').ok_or("endpoint needs a port, e.g. opc.tcp://0.0.0.0:4840")?;
    let port = port.parse::<u16>().map_err(|_| format!("invalid port {port:?}"))?;
    if host.is_empty() {
        return Err("endpoint host is empty".into());
    }
    Ok(ServerSettings { host: host.into(), port })
}

fn to_datetime(t: Option<SystemTime>) -> Option<DateTime> {
    t.map(|t| DateTime::from(chrono_from(t)))
}

fn chrono_from(t: SystemTime) -> opcua::types::DateTimeUtc {
    t.into()
}

fn status_for(q: Quality) -> StatusCode {
    match q {
        Quality::Good => StatusCode::Good,
        Quality::Bad => StatusCode::BadCommunicationError,
        Quality::Uninitialized => StatusCode::BadWaitingForInitialData,
    }
}

/// Build the server. Returns it with its handle; the caller runs and cancels it.
pub fn build(settings: &ServerSettings, devices: Vec<DeviceSpec>) -> Result<(opcua::server::Server, ServerHandle), String> {
    let user_tokens = [ANONYMOUS_USER_TOKEN_ID];
    let (server, handle) = ServerBuilder::new()
        .application_name("Modbus OPC UA Gateway")
        .application_uri("urn:modbus-opcua:gateway:server")
        .product_uri("urn:modbus-opcua:gateway")
        .host(settings.host.clone())
        .port(settings.port)
        .create_sample_keypair(true)
        .trust_client_certs(true)
        .pki_dir("./pki")
        .add_endpoint("none", ("/", SecurityPolicy::None, MessageSecurityMode::None, &user_tokens as &[&str]))
        .discovery_urls(vec!["/".to_owned()])
        .with_node_manager(simple_node_manager(
            NamespaceMetadata { namespace_uri: NAMESPACE_URI.to_owned(), ..Default::default() },
            "gateway",
        ))
        .build()?;

    let nm = handle.node_managers().get_of_type::<SimpleNodeManager>().ok_or("node manager missing")?;
    let ns = handle.get_namespace_index(NAMESPACE_URI).ok_or("namespace not registered")?;
    let id = |s: &str| NodeId::new(ns, s.to_string());

    let started = Instant::now();
    let devices: Vec<Arc<DeviceSpec>> = devices.into_iter().map(Arc::new).collect();
    {
        let space = nm.address_space();
        let mut sp = space.write();
        let objects = NodeId::from(ObjectId::ObjectsFolder);

        let gw = id("Gateway");
        ObjectBuilder::new(&gw, "Gateway", "Gateway").organized_by(objects.clone()).insert(&mut *sp);
        let dev_root = id("Devices");
        ObjectBuilder::new(&dev_root, "Devices", "Devices").organized_by(objects).insert(&mut *sp);

        // Gateway diagnostics.
        for (name, ty) in [("Version", DataTypeId::String), ("Uptime", DataTypeId::UInt64), ("DevicesOnline", DataTypeId::UInt32)] {
            let nid = id(&format!("Gateway/{name}"));
            VariableBuilder::new(&nid, name, name)
                .data_type(ty)
                .value(Variant::Empty)
                .access_level(AccessLevel::CURRENT_READ)
                .user_access_level(AccessLevel::CURRENT_READ)
                .component_of(gw.clone())
                .insert(&mut *sp);
        }
        {
            let devs = devices.clone();
            nm.inner().add_read_callback(id("Gateway/Version"), move |_, _, _| {
                Ok(DataValue::new_now(Variant::String(UAString::from(env!("CARGO_PKG_VERSION")))))
            });
            nm.inner().add_read_callback(id("Gateway/Uptime"), move |_, _, _| {
                Ok(DataValue::new_now(Variant::UInt64(started.elapsed().as_secs())))
            });
            nm.inner().add_read_callback(id("Gateway/DevicesOnline"), move |_, _, _| {
                let n = devs.iter().filter(|d| d.handle.diagnostics().connection == Connection::Connected).count();
                Ok(DataValue::new_now(Variant::UInt32(n as u32)))
            });
        }

        for dev in &devices {
            add_device(&mut sp, &nm, &id, &dev_root, dev);
        }
    }
    Ok((server, handle))
}

fn add_device(
    sp: &mut opcua::server::address_space::AddressSpace,
    nm: &Arc<SimpleNodeManager>,
    id: &dyn Fn(&str) -> NodeId,
    dev_root: &NodeId,
    dev: &Arc<DeviceSpec>,
) {
    let name = &*dev.handle.name;
    let dev_id = id(&format!("Devices/{name}"));
    ObjectBuilder::new(&dev_id, name, name)
        .description(format!("{} {}", dev.map.vendor, dev.map.model))
        .organized_by(dev_root.clone())
        .insert(sp);

    let mut groups: HashSet<String> = HashSet::new();
    let mut used: HashSet<(String, String)> = HashSet::new();
    for (idx, reg) in dev.map.registers.iter().enumerate() {
        if reg.unsupported.is_some() || !reg.access.readable() {
            continue;
        }
        let group = reg.group.clone().filter(|g| !g.is_empty()).unwrap_or_else(|| "Registers".into());
        let group_id = id(&format!("Devices/{name}/{group}"));
        if groups.insert(group.clone()) {
            ObjectBuilder::new(&group_id, group.as_str(), group.as_str()).organized_by(dev_id.clone()).insert(sp);
        }
        let leaf = if used.insert((group.clone(), reg.name.clone())) { reg.name.clone() } else { format!("{}#{idx}", reg.name) };
        let node = id(&format!("Devices/{name}/{group}/{leaf}"));
        add_register(sp, nm, &node, &group_id, reg, &dev.handle, idx);
    }

    // Per-device diagnostics.
    let diag_id = id(&format!("Devices/{name}/Diagnostics"));
    ObjectBuilder::new(&diag_id, "Diagnostics", "Diagnostics").organized_by(dev_id).insert(sp);
    let diags: [(&str, DataTypeId, fn(&crate::store::Diagnostics) -> Variant); 5] = [
        ("ConnectionStatus", DataTypeId::String, |d| Variant::String(UAString::from(format!("{:?}", d.connection)))),
        ("LastSuccessfulRead", DataTypeId::DateTime, |d| {
            to_datetime(d.last_successful_read).map(Variant::from).unwrap_or(Variant::Empty)
        }),
        ("ReadErrors", DataTypeId::UInt64, |d| Variant::UInt64(d.read_errors)),
        ("ConsecutiveErrors", DataTypeId::UInt32, |d| Variant::UInt32(d.consecutive_errors)),
        ("AverageLatency", DataTypeId::Double, |d| {
            d.average_latency.map(|l| Variant::Double(l.as_secs_f64() * 1000.0)).unwrap_or(Variant::Empty)
        }),
    ];
    for (dname, ty, f) in diags {
        let nid = id(&format!("Devices/{name}/Diagnostics/{dname}"));
        VariableBuilder::new(&nid, dname, dname)
            .data_type(ty)
            .value(Variant::Empty)
            .access_level(AccessLevel::CURRENT_READ)
            .user_access_level(AccessLevel::CURRENT_READ)
            .component_of(diag_id.clone())
            .insert(sp);
        let handle = dev.handle.clone();
        nm.inner().add_read_callback(nid, move |_, _, _| Ok(DataValue::new_now(f(&handle.diagnostics()))));
    }
}

fn add_register(
    sp: &mut opcua::server::address_space::AddressSpace,
    nm: &Arc<SimpleNodeManager>,
    node: &NodeId,
    parent: &NodeId,
    reg: &Register,
    handle: &DeviceHandle,
    idx: usize,
) {
    let kind = values::kind_of(reg);
    let mut b = VariableBuilder::new(node, reg.name.as_str(), reg.name.as_str())
        .data_type(kind.data_type())
        .value(Variant::Empty)
        .access_level(AccessLevel::CURRENT_READ)
        .user_access_level(AccessLevel::CURRENT_READ)
        .component_of(parent.clone());
    let mut desc = reg.description.clone().unwrap_or_default();
    if let Some(u) = &reg.unit {
        if !desc.is_empty() {
            desc.push(' ');
        }
        desc.push_str(&format!("[{u}]"));
    }
    if !desc.is_empty() {
        b = b.description(desc);
    }
    b.insert(sp);

    let handle = handle.clone();
    nm.inner().add_read_callback(node.clone(), move |_, _, _| {
        let Some(s) = handle.sample(idx) else { return Err(StatusCode::BadInternalError) };
        let variant = s.value.as_ref().map(|v| values::to_variant(kind, v)).unwrap_or(Variant::Empty);
        let mut dv = DataValue::new_now(variant);
        dv.status = Some(status_for(s.quality));
        dv.source_timestamp = to_datetime(s.timestamp);
        Ok(dv)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parsing() {
        let s = parse_endpoint("opc.tcp://0.0.0.0:4840").unwrap();
        assert_eq!((s.host.as_str(), s.port), ("0.0.0.0", 4840));
        assert_eq!(parse_endpoint("opc.tcp://h:1/path").unwrap().port, 1);
        assert!(parse_endpoint("opc.tcp://h").is_err());
        assert!(parse_endpoint("opc.tcp://h:x").is_err());
        assert!(parse_endpoint("http://h:1").is_err());
    }
}
