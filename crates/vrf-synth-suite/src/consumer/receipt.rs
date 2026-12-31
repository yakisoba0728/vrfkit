#![forbid(unsafe_code)]

//! Reconcile both presentations of the network and decoder counters with
//! the streams observed by the independent replay reader.
use super::{Result, ensure};
use serde_json::Value;
use vrf_engine::DecodeStats;
use vrf_net::NetStats;

pub fn diagnostic(
    net: &Value,
    sink: &Value,
    network: &NetStats,
    decode: &DecodeStats,
) -> Result<()> {
    counters(net, sink, network, decode, false)?;
    let residuals = &network.framing_residuals;
    ensure(
        net["partial_unclassified_errors"] == network.partial_unclassified_errors()
            && net["partial_overclassified_errors"] == network.partial_overclassified_errors()
            && net["content_blocks_lost"] == network.lost_content_blocks()
            && net["malformed_packet_bits"] == residuals.malformed_packet_bits
            && net["rep_layout_export_bits"] == residuals.rep_layout_export_bits
            && net["package_map_tails"] == residuals.package_map_tails
            && net["package_map_tail_bits"] == residuals.package_map_tail_bits,
        "diagnostic residual mismatch",
    )
}

pub fn export(doc: &Value, network: &NetStats, decode: &DecodeStats) -> Result<()> {
    let net = &doc["net"];
    let sink = &doc["sink"];
    counters(net, sink, network, decode, true)?;
    ensure(
        net["diagnostics_retained"] == network.diagnostics.len()
            && sink.get("movement_first_error")
                == Some(&serde_json::to_value(&decode.movement_first_error)?)
            && sink.get("struct_blob_first_error")
                == Some(&serde_json::to_value(&decode.struct_blob_first_error)?),
        "export diagnostics mismatch",
    )
}

fn counters(
    net: &Value,
    sink: &Value,
    network: &NetStats,
    decode: &DecodeStats,
    manifest: bool,
) -> Result<()> {
    for (key, expected) in network.counters() {
        if net[key] != expected {
            return Err(format!("network counter mismatch ({key})").into());
        }
    }
    for (key, expected) in decode.counters() {
        let key = match (manifest, key) {
            (true, "rpcs_emitted") => "sink_rpcs_emitted",
            (true, "actor_opens") => "sink_actor_opens",
            (true, "actor_closes") => "sink_actor_closes",
            (true, "content_blocks") => "sink_content_blocks",
            _ => key,
        };
        if sink[key] != expected {
            return Err(format!("decoder counter mismatch ({key})").into());
        }
    }
    Ok(())
}
