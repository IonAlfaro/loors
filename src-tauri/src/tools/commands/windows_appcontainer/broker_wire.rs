//! The requests to the broker and its answers, each with a size limit.

use super::*;

pub(in crate::tools::commands) const MAX_SCRIPT_BYTES: usize = 8192;
pub(in crate::tools::commands) const MAX_EXEC_REPLY: usize = 20 + 2 * CAPTURE_LIMIT;
pub(in crate::tools::commands) const MAX_PROPOSAL_REPLY: usize =
    MAX_EXEC_REPLY + 4 + super::super::broker_workspace::MAX_WIRE_BYTES;
pub(in crate::tools::commands) const MAX_LIFECYCLE_REPLY: usize =
    MAX_EXEC_REPLY + 4 + super::super::broker_workspace::MAX_LIFECYCLE_BYTES;

pub(in crate::tools::commands) fn isolated_script_line(script: &str) -> io::Result<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if script.trim().is_empty() || script.len() > MAX_SCRIPT_BYTES || script.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid isolated script",
        ));
    }
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    Ok(format!(
        "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
        STANDARD.encode(bytes)
    ))
}

pub(in crate::tools::commands) fn execute_snapshot(
    snapshot: &super::super::broker_workspace::ApprovedSnapshot,
    script: &str,
) -> io::Result<CapturedOutput> {
    let files = snapshot.files();
    if files.is_empty() {
        return Err(io::Error::other("Empty execution snapshot"));
    }
    let line = isolated_script_line(script)?;
    // Never run the script in the trusted broker or a host shell.
    // ContainedProcess verifies the AppContainer token and job membership
    // before resuming the child and supplies an empty environment.
    ContainedProcess::launch_with_staged_files(&native_powershell()?, &line, &files)?
        .capture(std::time::Duration::from_secs(15))
}

pub(in crate::tools::commands) fn encode_execution_reply(
    output: &CapturedOutput,
) -> io::Result<Vec<u8>> {
    if output.stdout.len() > CAPTURE_LIMIT || output.stderr.len() > CAPTURE_LIMIT {
        return Err(io::Error::other("Execution reply exceeds capture limit"));
    }
    let flags = u8::from(output.stdout_truncated) | (u8::from(output.stderr_truncated) << 1);
    let mut reply = vec![b'L', b'O', b'R', b'X', 1, flags, 0, 0];
    reply.extend_from_slice(&output.exit_code.to_le_bytes());
    reply.extend_from_slice(&(output.stdout.len() as u32).to_le_bytes());
    reply.extend_from_slice(&(output.stderr.len() as u32).to_le_bytes());
    reply.extend_from_slice(&output.stdout);
    reply.extend_from_slice(&output.stderr);
    Ok(reply)
}

pub(in crate::tools::commands) fn execute_and_propose(
    snapshot: &super::super::broker_workspace::ApprovedSnapshot,
    script: &str,
) -> io::Result<Vec<u8>> {
    let files = snapshot.files();
    if files.is_empty() {
        return Err(io::Error::other("Empty execution snapshot"));
    }
    let line = isolated_script_line(script)?;
    let (output, proposals) =
        ContainedProcess::launch_with_staged_files(&native_powershell()?, &line, &files)?
            .capture_with_proposals(std::time::Duration::from_secs(15), snapshot)?;
    let changed: Vec<_> = proposals
        .iter()
        .map(|p| super::super::broker_workspace::ApprovedFile {
            relative: &p.relative,
            bytes: &p.replacement,
        })
        .collect();
    let wire = super::super::broker_workspace::encode_wire(&changed)?;
    let mut reply = encode_execution_reply(&output)?;
    reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
    reply.extend_from_slice(&wire);
    Ok(reply)
}

pub(in crate::tools::commands) fn execute_lifecycle(
    snapshot: &super::super::broker_workspace::LifecycleSnapshot,
    script: &str,
) -> io::Result<Vec<u8>> {
    if snapshot.paths().is_empty() {
        return Err(io::Error::other("Empty lifecycle snapshot"));
    }
    let line = isolated_script_line(script)?;
    let (output, after) =
        ContainedProcess::launch_with_lifecycle(&native_powershell()?, &line, snapshot)?
            .capture_lifecycle_snapshot(std::time::Duration::from_secs(15), snapshot)?;
    let wire = after.encode()?;
    let mut reply = encode_execution_reply(&output)?;
    reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
    reply.extend_from_slice(&wire);
    Ok(reply)
}

pub(in crate::tools::commands) enum BrokerReply {
    Lifecycle(
        super::super::AppContainerCommandResult,
        Vec<super::super::broker_workspace::LifecycleChange>,
    ),
    Diagnostic(bool),
    Execution(super::super::AppContainerCommandResult),
    Proposals(
        super::super::AppContainerCommandResult,
        Vec<super::super::broker_workspace::ProposedReplacement>,
    ),
}

// Proposal and lifecycle replies share one bounded execution frame
// followed by exactly one length-prefixed manifest. Validate the
// envelope once, before interpreting either manifest format.
pub(in crate::tools::commands) fn decode_change_envelope(
    reply: &[u8],
    max_manifest: usize,
) -> io::Result<(super::super::AppContainerCommandResult, &[u8])> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid broker change response");
    let maximum = MAX_EXEC_REPLY
        .checked_add(4)
        .and_then(|n| n.checked_add(max_manifest))
        .ok_or_else(invalid)?;
    if reply.len() < 24 || reply.len() > maximum {
        return Err(invalid());
    }
    let out = u32::from_le_bytes(reply[12..16].try_into().map_err(|_| invalid())?) as usize;
    let err = u32::from_le_bytes(reply[16..20].try_into().map_err(|_| invalid())?) as usize;
    if out > CAPTURE_LIMIT || err > CAPTURE_LIMIT {
        return Err(invalid());
    }
    let end = 20 + out + err;
    if reply.len() < end + 4 {
        return Err(invalid());
    }
    let BrokerReply::Execution(output) =
        decode_broker_reply(BrokerOperation::ExecuteSnapshot, &reply[..end])?
    else {
        return Err(invalid());
    };
    if output.exit_code != 0 {
        return Err(invalid());
    }
    let length =
        u32::from_le_bytes(reply[end..end + 4].try_into().map_err(|_| invalid())?) as usize;
    if length == 0 || length > max_manifest || reply.len() - end - 4 != length {
        return Err(invalid());
    }
    Ok((output, &reply[end + 4..]))
}

pub(in crate::tools::commands) fn decode_supervised_reply(
    operation: BrokerOperation,
    reply: &[u8],
    original: Option<&[super::super::broker_workspace::ApprovedFile<'_>]>,
) -> io::Result<BrokerReply> {
    if operation != BrokerOperation::ExecuteAndPropose || reply == b"{\"version\":1,\"ok\":false}\n"
    {
        return decode_broker_reply(operation, reply);
    }
    let (output, manifest) =
        decode_change_envelope(reply, super::super::broker_workspace::MAX_WIRE_BYTES)?;
    let original = original
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing original manifest"))?;
    let proposals = super::super::broker_workspace::proposals_from_wire(original, manifest)?;
    Ok(BrokerReply::Proposals(output, proposals))
}

pub(in crate::tools::commands) fn decode_lifecycle_reply(
    original: &super::super::broker_workspace::LifecycleSnapshot,
    reply: &[u8],
) -> io::Result<BrokerReply> {
    if reply == b"{\"version\":1,\"ok\":false}\n" {
        return Ok(BrokerReply::Diagnostic(false));
    }
    let (output, manifest) =
        decode_change_envelope(reply, super::super::broker_workspace::MAX_LIFECYCLE_BYTES)?;
    let after = super::super::broker_workspace::LifecycleSnapshot::decode(manifest)?;
    Ok(BrokerReply::Lifecycle(output, original.changes(after)?))
}

pub(in crate::tools::commands) fn validate_broker_exit(
    code: u32,
    reply: Option<BrokerReply>,
) -> io::Result<BrokerReply> {
    match (code, reply) {
        (0, Some(reply @ BrokerReply::Diagnostic(true)))
        | (0, Some(reply @ BrokerReply::Execution(_)))
        | (0, Some(reply @ BrokerReply::Proposals(_, _)))
        | (0, Some(reply @ BrokerReply::Lifecycle(_, _))) => Ok(reply),
        (1, Some(BrokerReply::Diagnostic(false))) => {
            Err(io::Error::other("AppContainer broker operation failed"))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Broker exit status does not match reply",
        )),
    }
}

pub(in crate::tools::commands) fn decode_broker_reply(
    operation: BrokerOperation,
    reply: &[u8],
) -> io::Result<BrokerReply> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid broker response");
    if reply == b"{\"version\":1,\"ok\":false}\n" {
        return Ok(BrokerReply::Diagnostic(false));
    }
    if operation != BrokerOperation::ExecuteSnapshot {
        return if reply == b"{\"version\":1,\"ok\":true}\n" {
            Ok(BrokerReply::Diagnostic(true))
        } else {
            Err(invalid())
        };
    }
    if reply.len() < 20
        || reply.len() > MAX_EXEC_REPLY
        || &reply[..5] != b"LORX\x01"
        || reply[5] & !3 != 0
        || reply[6..8] != [0, 0]
    {
        return Err(invalid());
    }
    let code = u32::from_le_bytes(reply[8..12].try_into().map_err(|_| invalid())?);
    let out = u32::from_le_bytes(reply[12..16].try_into().map_err(|_| invalid())?) as usize;
    let err = u32::from_le_bytes(reply[16..20].try_into().map_err(|_| invalid())?) as usize;
    if out > CAPTURE_LIMIT || err > CAPTURE_LIMIT || 20 + out + err != reply.len() {
        return Err(invalid());
    }
    Ok(BrokerReply::Execution(
        super::super::AppContainerCommandResult {
            exit_code: code,
            stdout: reply[20..20 + out].to_vec(),
            stderr: reply[20 + out..].to_vec(),
            stdout_truncated: reply[5] & 1 != 0,
            stderr_truncated: reply[5] & 2 != 0,
        },
    ))
}
