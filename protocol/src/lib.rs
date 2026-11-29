//! Default endpoint and table schema shared by the shard and CLI.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

pub const DEFAULT_ADDR: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 7345));
pub const TABLE_NAME: &str = "dynamite";
pub const KEY_ATTRIBUTE: &str = "key";
pub const VALUE_ATTRIBUTE: &str = "value";
