# Daybreak Universal MCP Hub (BuildLang 2.0.0, N88)

**Provider-agnostic, zero-lock-in, native Model Context Protocol (MCP) hub and defensive security/context runtime compiled with BuildLang 2.0.0.**

## Why Daybreak Universal Exists

Vendor-locked security and repository plugins tie standard repo scanning and defensive workflows to a single cloud vendor account or closed host runtime. `daybreak_universal_mcp_hub` is a standalone, self-contained native binary compiled from `universe/omniverse/daybreak_universal_mcp_hub.bld` with `buildc 2.0.0` (`-O 3 --superopt --emit-cert`):

- **Zero OpenAI lock-in:** No OpenAI account, no vendor API key, and no proprietary host runtime required.
- **Zero Blue/Red approval gates:** Standard defensive repository scans and Defense Factory workflows work out of the box locally.
- **Runs everywhere:** Compiles to native executables on Windows, macOS, and Linux (and portable C/WASM targets) and speaks standard MCP JSON-RPC 2.0 over stdio to any client.
- **Zero vendor telemetry:** Strict zero-egress enforcement rejects any outbound vendor telemetry fail-closed (`-882`).

## Architecture

### 1. Universal MCP JSON-RPC 2.0 Transport & Capability Router

The hub implements deterministic JSON-RPC 2.0 validation and dispatch across the five core MCP operations:

| Method ID | MCP JSON-RPC 2.0 Method | Purpose |
| :--- | :--- | :--- |
| `1` | `initialize` | Session handshake, manifest signature check, capability negotiation |
| `2` | `tools/list` | Advertise verified capability-scoped tools |
| `3` | `tools/call` | Execute defensive repo scan, Defense Factory, and provenance tools |
| `4` | `resources/list` | Enumerate durable-log RAW-RAG context and synced instructions |
| `5` | `resources/read` | Read tenant-isolated context, forum ledger, and receipt chains |

Identical protocol behavior is verified across all 8 host profiles:

1. Antigravity (`host_id=101`)
2. Gemini CLI / Gemini hosts (`host_id=102`)
3. Claude Desktop / Claude Code (`host_id=103`)
4. Codex (`host_id=104`)
5. OpenCode (`host_id=105`)
6. VS Code / Cursor (`host_id=106`)
7. Local Ollama / vLLM (`host_id=107`)
8. Standalone CLI (`host_id=108`)

### 2. Unified Capabilities in One Native Binary

All six former-release capabilities are unified behind an explicit 6-bit capability mask (`0..63`) enforced on every request:

| Bit | Mask | Capability | Subsystem Lineage |
| :--- | :--- | :--- | :--- |
| `0` | `1` | `defense_scan` | Out-of-the-box repo security scan & Defense Factory (zero approval gate) |
| `1` | `2` | `raw_rag` | Durable-log RAW-RAG context persistence (`N76`/`N82`, `flywheel/harness/durable_log_rag`) |
| `2` | `4` | `canon_sync` | Cross-harness instruction synchronization (`canon`) |
| `3` | `8` | `forum_ledger` | Multi-model signed decision ledger (`forum`) |
| `4` | `16` | `provenance` | Offline cryptographic provenance & receipt chaining (`emet`/`cmmns`) |
| `5` | `32` | `accountable_surface` | Fail-closed capability, tenant, and egress scoping (`Accountable Surface`) |

### 3. Fail-Closed Security Controls (`6/6` Verified)

Every build runs a built-in self-test suite with six planted failing controls that must all be rejected fail-closed:

| Control | Return Code | Failure Condition |
| :--- | :--- | :--- |
| 1 | `-881` | Unauthorized tool capability (bit outside `session.granted_caps & manifest.declared_caps`) |
| 2 | `-882` | Vendor-lock-in telemetry egress (`telemetry_egress_bytes != 0` or `vendor_lock_flag != 0` or `approval_gate_req != 0`) |
| 3 | `-883` | Malformed JSON-RPC 2.0 schema (wrong version, invalid `req_id` or `method_id`, uninitialized call) |
| 4 | `-884` | Tampered receipt chain (broken `prev_hash`, altered entry digest, or mismatched `expected_root`) |
| 5 | `-885` | Cross-tenant context leak (`req.tenant_id != session.tenant_id` or `rag_owner_tenant != session.tenant_id`) |
| 6 | `-886` | Unverified plugin manifest (`manifest_sig_ok != 1` or zero `manifest_digest`) |

## Quickstart (Windows / macOS / Linux)

### 1. Build and Certify from Source

Requires `buildc 2.0.0` (from this repository's `compiler/` crate).

```bash
# Type-check the BuildLang source
buildc check universe/omniverse/daybreak_universal_mcp_hub.bld

# Compile native binary with V5 e-graph superoptimization and emit proof certificate
buildc -O 3 --superopt \
  --emit-cert universe/omniverse/daybreak_universal_mcp_hub.cert.json \
  -o daybreak_universal_mcp_hub \
  universe/omniverse/daybreak_universal_mcp_hub.bld

# Independently verify the superopt certificate (fail-closed)
buildc verify-cert universe/omniverse/daybreak_universal_mcp_hub.cert.json

# Verify 3-run deterministic codegen
buildc build-hash --runs 3 universe/omniverse/daybreak_universal_mcp_hub.bld

# Run the native binary self-test (all 8 hosts, 5 MCP methods, 6/6 planted controls)
./daybreak_universal_mcp_hub
```

On Windows, append `.exe` to the output binary name (`daybreak_universal_mcp_hub.exe`).

### 2. Expected Verification Output

```text
OK: buildlang.superopt-cert/v1 verified (target=c, rewrites=3, cost=6->0, sha256=...)
PASS: daybreak_universal_mcp_hub green (hosts=8 methods=5 dispatches=40 caps=63 telemetry_egress=0 receipt_root=912029061 controls=6/6)
```

### 3. Register with Any MCP Client

Add the compiled binary to your client's MCP server configuration (Antigravity, Claude Desktop, Claude Code, Cursor, VS Code, OpenCode, Gemini CLI, or Codex). No OpenAI account or cloud API token is required:

```json
{
  "mcpServers": {
    "daybreak-universal": {
      "command": "daybreak_universal_mcp_hub",
      "args": []
    }
  }
}
```

For local-only inference stacks (Ollama, vLLM, or standalone CLI), invoke the binary directly over stdio or point your MCP bridge at `daybreak_universal_mcp_hub`. All receipt chains, RAW-RAG context persistence, instruction sync, and defensive scans operate 100% locally with zero outbound vendor telemetry.
