import "@/lib/webkit";
// Browser-only fixture. Nothing reaches native IPC, a real service, or a user profile.
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import Roots from "@/pages/roots";
import Logs from "@/pages/logs";
import { GrantAnnouncements, GrantTime } from "@/components/grant-time";
import ClearLogsDialog from "@/components/clear-logs-dialog";
import LogExportDialog, { parseLog, filterLogRows } from "@/components/log-export-dialog";
import { TooltipProvider } from "@/components/ui/tooltip";
import { LanguageProvider } from "@/lib/i18n";
import "@/index.css";

const root = createRoot(document.getElementById("root"));
const listeners = {};
window.isTauri = true;
window.calls = [];
window.reads = [];
window.batches = { audit: [], runtime: [] };
window.pendingSnapshots = [];
window.__TAURI_INTERNALS__ = {
  metadata: { currentWindow: { label: "test" } },
  transformCallback: fn => fn,
  async invoke(command, args) {
    if (command === "plugin:event|listen") {
      listeners[args.event] = args.handler;
      return 1;
    }
    if (command === "plugin:window|is_visible") return true;
    if (command === "can_prune_audit") return !window.unreadableStore;
    if (command === "check_legacy") return null;
    if (command === "get_snapshot") return new Promise(resolve => window.pendingSnapshots.push(resolve));
    if (command === "macos_access_status") return state.health;
    if (command === "list_local_disks") return state.drives ?? ["drive-c", "drive-d"];
    if (command === "get_logs" || command === "read_export_logs") {
      window.reads.push({ command, args });
      const entries = await window.batches[args.kind];
      if (entries === "reject") throw new Error("read failed");
      if (!Array.isArray(entries)) return entries;
      return { entries, last_seq: entries.at(-1)?.seq ?? 0, gap: false, error: null };
    }
    if (command === "open_log_history") {
      const summary = { errors: {}, truncated: [], owners: {} };
      window.archive = [];
      for (const kind of ["audit", "runtime"]) {
        const batch = await window.batches[kind];
        if (batch === "reject" || batch.error) summary.errors[kind] = "read failed";
        if (batch.truncated) summary.truncated.push(kind);
        for (const row of Array.isArray(batch) ? batch : batch.entries ?? []) {
          const parsed = parseLog(row);
          window.archive.push(parsed);
          const obj = parsed.object;
          if (obj?.token_id) summary.owners["id:" + obj.token_id] = obj.token_name;
        }
      }
      return summary;
    }
    if (command === "close_log_history") return;
    if (command === "preview_log_history") {
      const f = args.filter;
      const matches = filterLogRows(window.archive, f.scope, f.query, "all", f.result, Date.now(), f.token);
      return { count: matches.length, unsaved: matches.some(r => !r.record.persisted) };
    }
    if (command === "export_logs") {
      if (args.filter && !args.filter.query && window.archive.reduce((n, r) => n + r.record.text.length, 0) > 32 * 1024 * 1024) throw "EXPORT_TOO_LARGE";
      window.calls.push({ command, args });
      if (window.failSave) throw new Error("Disk full");
      return null;
    }
    throw new Error(command);
  },
};
window.emitClear = () => listeners["bridge-log-gap"]({ payload: "cleared" });
window.emitLog = payload => listeners["bridge-log"]({ payload });

const state = {
  view: "roots", open: true, tokens: [], timed_grants: [],
  file_access: { mode: "folders", roots: { one: "/qa/one", two: "/qa/two" },
    search: "folders", read: "folders", write: "folders" },
};
window.renderQA = (patch) => {
  Object.assign(state, patch);
  const bridge = {
    snapshot: {
      profile: "development", platform: "macos", desktop: { exec_enabled: true },
      token_store_state: "loaded", agent_enabled: true, exec_available: true, exec_enabled: true, exec_supported: true,
      exec_sessions: [], ...state, agent_tokens: state.tokens,
    },
    windowVisible: true,
    async run(_, command, args) {
      window.calls.push({ command, args });
      if (command === "pick_directory") return { ok: true, data: state.path ?? null };
      if (command === "save_file_access") {
        if (state.fail) return { ok: false, error: "save failed" };
        window.renderQA({ file_access: args.policy });
      }
      if (command === "clear_logs") {
        return { ok: true, data: { removed: state.clearRemoved ?? 2 } };
      }
      return { ok: true, data: { revoked_grants: 1, skipped_grants: 0, aborted_jobs: 0, cleared_sessions: 0 } };
    },
  };
  flushSync(() => root.render(
    <LanguageProvider language={state.language ?? "zh-CN"}>
      <TooltipProvider>
        {state.view === "timer" ? <>
          <GrantAnnouncements snapshot={bridge.snapshot} />
          {state.timed_grants.map(grant => <GrantTime key={grant.grant_id} snapshot={bridge.snapshot} expires={grant.expires_at_ms} />)}
        </> : state.view === "bridge" ? <BridgeTest /> : state.view === "logs" ? (
          <>
            <Logs
              selected
              bridge={bridge}
              onOpenClearLogs={() => window.renderQA({ clearOpen: true, clearDefaultScope: "deleted_muses" })}
            />
            <ClearLogsDialog
              open={Boolean(state.clearOpen)}
              onOpenChange={clearOpen => window.renderQA({ clearOpen })}
              bridge={bridge}
              defaultScope={state.clearDefaultScope ?? "all"}
            />
          </>
        ) :
          state.view === "export" ? <LogExportDialog open={state.open} bridge={bridge}
            onOpenChange={open => window.renderQA({ open })} initialTokenFilter={state.filter} /> :
            <Roots bridge={bridge} />}
      </TooltipProvider>
    </LanguageProvider>,
  ));
};

import { useBridge } from "@/lib/use-bridge";
function BridgeTest() {
  const { snapshot, refresh } = useBridge();
  window.refreshState = () => { void refresh(); };
  window.snapshotEvent = payload => listeners["bridge-snapshot"]({ payload });
  return <output id="bridge">{JSON.stringify(snapshot)}</output>;
}
