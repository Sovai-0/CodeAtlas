"""Run after npm --prefix ui run build. Requires Python Playwright and Chromium."""

import threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from playwright.sync_api import expect, sync_playwright


# Never use host settings. The test controls every read and write via the Tauri bridge.
BRIDGE = """
const client = id => ({
  id, label: id, detected: id !== "absent", configured: false,
  config: {state: "missing", revision: "start"},
  format: "json", snippet: "{}", config_path: id + ".json"
});
const info = window.mockInfo = {
  path: {install_entry: "current", in_path: false},
  clients: ["first", "second", "absent"].map(client),
  global_guides: ["first", "second"].map(client)
};
window.reads = [];
window.writes = [];
window.__TAURI_INTERNALS__ = {
  invoke: async (cmd, args) => {
    if (cmd === "tray_language") return;
    if (cmd === "local_activity") {
      const state = window.logState ??= {enabled:false, events:[]};
      if (args.action === "enable") state.enabled = true;
      if (args.action === "disable") state.enabled = false;
      if (args.action === "clear") state.events = [];
      return structuredClone(state);
    }
    if (cmd === "recent_projects") return [{name: "Sample", root: "sample"}];
    if (cmd === "open_project") return args.root;
    if (cmd === "project_status") return {phase: "idle"};
    if (cmd === "project_changes") return [];
    if (cmd === "project_metrics") return {
      latest:null, estimated_full_source_tokens:100, memory_entries:0,
      benchmark:window.sample, agent_benchmark:window.live
    };
    if (cmd === "memory_status") return {mode:"Personal",status:"outside_git", decisions_ignored:null};
    if (cmd === "memory_mode") {
      if (args.apply) throw "Memory or Git rules changed";
      return {mode:"Personal",shared:[],counts:{"decisions.jsonl":50},
        preview:args.target ? {token:"mode",rules:".gitignore:8",diff:"+!/.codeatlas/memory/decisions.jsonl"} : null};
    }
    if (cmd === "preview_cleanup") {
      if (args.full && window.badMemory) throw "Unreadable memory";
      return {path:"sample/.codeatlas", token:"verified", files:["index.db"],
        counts:args.full ? {decisions:2, solved:1, issues:3, conventions:4, archived:5} : null};
    }
    if (cmd === "apply_cleanup") {
      window.removals.push(args.request);
      return new Promise((resolve,reject) => {window.finishCleanup = () => reject("Database busy");});
    }
    if (cmd === "project_memory") {
      const row = {key:"note:1", kind:"decision", title:"Example decision", details:"",
        tags:["review"], stale:[], anchors:[], status:"active", summary:"Old text"};
      if (args.edit) {
        window.lastEdit = args.edit;
        if (window.writeError) throw "Index sync failed";
        row.summary = "Agent text";
        row.status = "archived";
      }
      return {token:args.edit ? "new" : "original", conflict:!!args.edit, rows:[row],
        indexed:true, boundaries:[], patterns:{}};
    }
    if (cmd === "plugin:dialog|open") return args.options.directory ? "private" : "backup.json";
    if (cmd === "export_memory") return {count:2,path:"private/copy.json"};
    if (cmd === "preview_memory") return {
      created_at: 1, count: 2, new: ["issue"], matching: ["conventions"], local_only:["bug"],
      conflicts:[{id:"decision",current:{title:"Current title"},incoming:{title:"New title"}}],
      token:"preview", invalid: window.invalid ? ["Bad entry"] : []
    };
    if (cmd === "restore_memory") {
      window.restored = args;
      if (window.failSync) throw "Memory index sync failed";
      return {changed:true, indexed:true, count:3, safety:"private/before.json"};
    }
    if (cmd === "check_mcp_server") {
      if (args.client !== "first" || args.revision !== "start") throw "Wrong settings";
      if (window.outcome === "failure") throw "CLI missing";
      if (window.outcome === "wait") return new Promise(resolve => {
        window.finishCheck = () => resolve({state:"responding",version:"obsolete",count:7});
      });
      return {state:window.outcome, version:"0.6.0", count:7, binary:"codeatlas", ms:42};
    }
    if (cmd === "agent_setup_status") {
      const action = reads.shift();
      if (action === "deny") throw "Access denied";
      if (action === "wait") return new Promise(resolve => {
        window.finishRead = () => resolve({...info, path: {install_entry: "obsolete"}});
      });
      return structuredClone(args?.client ? info.clients.find(c => c.id === args.client).config : info);
    }
    if (cmd === "integration_change" && !args.apply) {
      return {action:args.remove?"remove":"add",path:args.target+".json",token:"verified",diff:"+ managed"};
    }
    if (cmd === "integration_change" && args.kind==="path") {
      writes.push("path");
      return new Promise(resolve => { window.finishWrite = () => resolve({updated: true}); });
    }
    if (cmd === "integration_change") {
      const key = args.kind + ":" + args.target;
      writes.push(key);
      if (key.endsWith(":second") && writes.filter(v => v === key).length === 1)
        throw "File is read-only";
      return {updated: true};
    }
    throw new Error("Unexpected command " + cmd);
  }
};
"""


def check_activity(page):
    panel = page.locator(".activity")
    panel.get_by_text("Enable logging").click()
    expect(panel).to_contain_text("atlas_context")
    page.evaluate("""() => {
      const event = (operation, duration_us, project, client, error = null, age = 0) =>
        ({operation, client, project, duration_us, error, time:Date.now()-age});
      window.logState.events = [
        event("initialize",10,null,"codex"),
        event("tools/list",20,null,"codex"),
        event("diagnostic",100,null,"CodeAtlas","timeout"),
        event("atlas_delta",5000,"second",null,null,7200000),
        event("atlas_search",1000,"sample","codex"),
        event("atlas_context",3000,"sample","codex","invalid_params")
      ];
    }""")
    expect(panel).to_contain_text("3 tool calls", timeout=9000)
    expect(panel).to_contain_text("2 active projects")
    expect(panel).to_contain_text("1 error")
    expect(panel).to_contain_text("3 ms")
    panel.locator("summary").click()
    expect(panel).to_contain_text("invalid_params")
    expect(panel).to_contain_text("timeout")
    panel.get_by_label("Activity period").select_option("1")
    expect(panel).to_contain_text("2 ms")
    panel.get_by_label("Activity client").select_option("codex")
    panel.get_by_label("Activity project").select_option("second")
    expect(panel).to_contain_text("0 tool calls")
    panel.get_by_text("Clear history").click()
    panel.get_by_text("Clear all projects").click()
    expect(panel).to_contain_text("Event details (0)")
    panel.get_by_text("Disable logging").click()
    expect(panel).to_contain_text("Recording off")


def check(page):
    opener = page.get_by_role("button", name="Agents", exact=True)
    dialog = page.get_by_role("dialog", name="Connect MCP Agents & CLI")
    alert = dialog.get_by_role("alert")
    close = dialog.locator("button.x")

    def button(name):
        return dialog.get_by_role("button", name=name, exact=True)

    page.evaluate("reads.push('deny')")
    opener.click()
    expect(alert).to_contain_text("Access denied")
    expect(dialog).not_to_contain_text("Inspecting")
    expect(close).to_be_focused()
    page.keyboard.press("Shift+Tab")
    expect(alert.get_by_role("button", name="Close")).to_be_focused()
    page.keyboard.press("Tab")
    expect(close).to_be_focused()
    page.keyboard.press("Escape")
    expect(opener).to_be_focused()

    page.evaluate("reads.push('wait')")
    opener.click()
    page.wait_for_function("typeof window.finishRead === 'function'")
    page.keyboard.press("Escape")
    opener.click()
    expect(dialog).to_contain_text("current")
    page.evaluate("finishRead()")
    expect(dialog).not_to_contain_text("obsolete")
    expect(dialog).to_contain_text("current")
    close.click()

    page.evaluate("reads.push('wait')")
    opener.click()
    expect(alert).to_contain_text("timed out", timeout=15000)
    button("Retry").click()
    expect(dialog).to_contain_text("current")
    page.evaluate("finishRead()")
    expect(dialog).not_to_contain_text("obsolete")
    expect(alert).to_have_count(0)

    for label, command in [
        ("Connect all detected", "mcp"),
        ("Add to all detected", "global"),
    ]:
        page.evaluate("writes.length = 0")
        button(label).click()
        expect(dialog.locator(".integration-review")).to_contain_text("first.json")
        expect(dialog.locator(".integration-review")).not_to_contain_text("absent.json")
        assert page.evaluate("writes.length") == 0
        button("Apply selected (2)").click()
        expect(dialog.locator(".toast-banner")).to_contain_text("first")
        expect(alert).to_contain_text("second")
        expect(alert).to_contain_text("File is read-only")
        page.evaluate("reads.push('deny')")
        button("Retry failed").click()
        button("Apply selected (1)").click()
        expect(alert).to_contain_text("out of date")
        expect(dialog).to_contain_text("current")
        expect(dialog).not_to_contain_text("File is read-only")
        button("Retry").click()
        expect(alert).to_have_count(0)
        expect(button(label)).to_be_enabled()
        assert page.evaluate("writes") == [
            command + ":first", command + ":second", command + ":second"
        ]

    button("Add CLI to PATH").click()
    button("Apply selected (1)").click()
    expect(dialog).to_contain_text("won’t cancel")
    page.keyboard.press("Escape")
    opener.click()
    expect(dialog).to_contain_text("Saving settings")
    page.evaluate("finishWrite()")
    expect(dialog).to_contain_text("current")
    expect(dialog).not_to_contain_text("Added CLI")
    assert page.evaluate("writes.filter(k => k === 'path').length") == 1
    assert dialog.evaluate("e => e.scrollWidth <= e.clientWidth")
    page.keyboard.press("Escape")
    expect(opener).to_be_focused()

    page.evaluate("""Object.assign(mockInfo.clients[0], {
        configured:true, config:{state:"recognized",revision:"start",via_path:true,resolved:"codeatlas"}
    })""")
    opener.click()
    actions = button("Actions for first")
    actions.click()
    expect(button("Check server")).to_be_disabled()
    expect(button("Copy path")).to_be_visible()
    expect(button("Copy configuration")).to_be_visible()
    page.keyboard.press("Escape")
    expect(actions).to_be_focused()
    expect(button("Check server")).to_have_count(0)
    page.keyboard.press("Escape")
    page.get_by_text("Repositories", exact=True).click()
    page.get_by_text("Open graph", exact=True).click()
    page.locator(".tools-toggle").click()
    connect = page.get_by_role("button", name="Connect MCP", exact=True)
    connect.click()
    row = dialog.locator(".mcp-row").first
    actions.click()
    button("Disconnect").click()
    expect(dialog.locator(".integration-review")).to_contain_text("first · remove")
    button("Cancel").click()
    expect(dialog.locator(".integration-review")).to_have_count(0)
    assert "mcp:first" not in page.evaluate("writes")
    for outcome, result in [("timeout", "Timeout"), ("failure", "CLI missing"), ("responding", "7 tools")]:
        page.evaluate("value => window.outcome = value", outcome)
        actions.click()
        button("Check server").click()
        expect(row).to_contain_text(result)
        steps = dialog.get_by_label("First steps")
        expect(steps).to_contain_text(("✓" if outcome == "responding" else "○") + " Server responding")
        expect(steps).to_contain_text("○ Agent call received")
    button("Skip").click()
    expect(steps).to_have_count(0)
    page.evaluate("""window.logState={enabled:true, events:[
        {operation:"atlas_context",client:"codex",project:"other",time:10},
        {operation:"tools/list",client:"codex",project:"sample",time:11},
        {operation:"atlas_search",client:"codex",project:"sample",time:12,error:"tool_error"}]}""")
    button("Show first steps").click()
    expect(steps).to_contain_text("No successful call")
    page.evaluate("logState.events.push({operation:'atlas_context',client:'codex',project:'sample',time:Date.now()})")
    expect(steps).to_contain_text("✓ Agent call received", timeout=7000)
    page.evaluate("window.logState={enabled:false,events:[]}")
    page.evaluate("mockInfo.clients[0].config.revision = 'external'")
    expect(row).to_contain_text("Not checked", timeout=7000)
    page.evaluate("mockInfo.clients[0].config.revision = 'start'")
    button("Reload settings").click()
    expect(row).to_contain_text("Not checked")
    page.evaluate("window.outcome = 'wait'")
    actions.click()
    button("Check server").click()
    expect(row).to_contain_text("Checking…")
    page.keyboard.press("Escape")
    connect.click()
    page.evaluate("finishCheck()")
    expect(row).to_contain_text("Not checked")
    expect(row).not_to_contain_text("obsolete")
    page.keyboard.press("Escape")

    page.evaluate("window.removals = []; window.badMemory = true")
    page.get_by_text("Project actions", exact=True).click()
    page.get_by_text("Manage project data…", exact=True).click()
    cleanup = page.get_by_role("dialog", name="Manage project data")
    cleanup.get_by_text("Delete project data", exact=True).click()
    expect(cleanup.get_by_role("alert")).to_contain_text("Could not verify contents")
    expect(cleanup).not_to_contain_text("Decisions 0")
    delete = cleanup.get_by_text("Back up and delete", exact=True)
    expect(delete).to_be_disabled()
    page.evaluate("window.badMemory = false")
    cleanup.get_by_text("Review again", exact=True).click()
    expect(cleanup).to_contain_text("Archived 5")
    cleanup.get_by_label("Type DELETE").fill("DELETE")
    expect(delete).to_be_disabled()
    cleanup.get_by_text("Choose backup folder…", exact=True).click()
    expect(delete).to_be_enabled()
    delete.evaluate("button => {button.click(); button.click()}")
    expect(cleanup.get_by_text("Working…", exact=True)).to_be_disabled()
    page.keyboard.press("Escape")
    expect(cleanup).to_be_visible()
    assert page.evaluate("window.removals.length") == 1
    page.evaluate("window.finishCleanup()")
    expect(cleanup.get_by_role("alert")).to_contain_text("Database busy")
    page.keyboard.press("Escape")
    expect(cleanup).not_to_be_visible()
    memory = page.locator(".memory-info")
    memory.locator("summary").click()
    memory.get_by_text("Memory mode…", exact=True).click()
    mode = page.get_by_role("dialog", name="Memory mode")
    mode.get_by_label("Mode", exact=True).select_option("Shared")
    preview_mode = mode.get_by_text("Preview mode", exact=True)
    expect(preview_mode).to_be_disabled()
    mode.get_by_text("decisions.jsonl · 50").click()
    preview_mode.click()
    expect(mode).to_contain_text(".gitignore:8")
    mode.get_by_text("Apply Shared", exact=True).click()
    expect(mode.get_by_role("alert")).to_contain_text("Git rules changed")
    expect(preview_mode).to_be_visible()
    page.keyboard.press("Escape")
    expect(mode).not_to_be_visible()
    memory.get_by_text("Export memory", exact=True).click()
    expect(memory).to_contain_text("private/copy.json")
    review = page.get_by_role("dialog", name="Review memory backup")
    upload = memory.get_by_text("Import memory", exact=True)
    apply = review.get_by_role("button", name="Choose folder and restore", exact=True)
    page.evaluate("window.invalid = true")
    upload.click()
    expect(review).to_contain_text("Bad entry")
    expect(apply).to_be_disabled()
    page.keyboard.press("Escape")
    assert page.evaluate("window.restored") is None
    page.evaluate("window.invalid = false")
    upload.click()
    expect(review.get_by_label("Resolve decision")).to_have_value("current")
    review.get_by_text("Compare current and incoming").click()
    expect(review).to_contain_text("New title")
    assert review.evaluate("e => e.scrollWidth <= e.clientWidth")
    review.get_by_label("Resolve decision").select_option("incoming")
    page.evaluate("window.failSync = true")
    apply.click()
    expect(review.get_by_role("alert")).to_contain_text("sync failed")
    assert page.evaluate("restored.choices") == {"token":"preview", "replace":["decision"], "exact":False}
    page.evaluate("window.failSync = false")
    apply.click()
    expect(memory).to_contain_text("private/before.json")
    upload.click()
    review.get_by_role("checkbox").check()
    review.get_by_role("button", name="Choose folder and replace all memory").click()
    expect(review).to_have_count(0)
    assert page.evaluate("restored.choices.exact")
    page.locator(".tabs").get_by_text("memory", exact=True).click()
    memory = page.locator(".memory-list")
    expect(memory).to_contain_text("Unknown")
    page.get_by_label("Search memory").fill("absent")
    expect(memory).to_contain_text("No matching records")
    page.get_by_label("Search memory").fill("review")
    memory.get_by_text("Edit", exact=True).click()
    editor = page.locator(".memory-form")
    draft = editor.locator("[name=summary]")
    draft.fill("Local draft")
    page.evaluate("window.writeError = true")
    editor.get_by_text("Save", exact=True).click()
    expect(editor).to_contain_text("Index sync failed")
    expect(draft).to_have_value("Local draft")
    page.evaluate("window.writeError = false")
    editor.get_by_text("Save", exact=True).click()
    expect(editor).to_contain_text("Agent text")
    expect(draft).to_have_value("Local draft")
    assert page.evaluate("window.lastEdit[0]") == "original"
    editor.get_by_text("Cancel", exact=True).click()
    page.get_by_label("Status", exact=True).select_option("archived")
    expect(memory).to_contain_text("Agent text")
    memory.get_by_text("Delete…", exact=True).click()
    editor.get_by_text("Cancel", exact=True).click()
    assert page.evaluate("window.lastEdit[1].action") == "edit"
    metrics = page.locator(".tabs").get_by_text("metrics", exact=True)
    metrics.click()
    panel = page.locator(".panel")
    expect(panel).to_contain_text("No retrieval data")
    for base, actual, label in [(1000,800,"Saved · 200"), (1000,1000,"No change · 0"),
                                (1000,1200,"Extra spent · 200"), (0,1200,"(N/A)")]:
        page.locator(".tabs").get_by_text("changes", exact=True).click()
        page.evaluate("""([base,actual]) => {
          window.sample = { max_tokens: 1500, cases: [], version:"0.6.0", generated_at:10,
            summary:{total_atlas_bpe_tokens:actual,total_rg_bpe_tokens:base} };
          window.live = { format:"paired-v1", generated_at:10, revision:"sample", suite:"example",
            runs:[{task:"sample task", arm:"control", input_tokens:0, success:false}] };
        }""", [base,actual])
        metrics.click()
        expect(panel).to_contain_text(label)
        expect(panel).to_contain_text("sample task")
        expect(panel).not_to_contain_text("NaN")
        expect(panel).not_to_contain_text("Infinity")
        if actual > base:
            expect(panel.locator(".rem")).to_contain_text("Extra spent")


def main():
    import tabs_smoke
    import navigation_smoke
    import projects_smoke
    import graph_smoke
    dist = Path(__file__).resolve().parents[1] / "ui" / "dist"
    handler = partial(SimpleHTTPRequestHandler, directory=str(dist))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch()
        try:
            page = browser.new_page(viewport={"width": 750, "height": 540})
            page.add_init_script(BRIDGE)
            page.goto(f"http://127.0.0.1:{server.server_port}")
            page.locator(".sections").get_by_text("Activity", exact=True).click()
            check_activity(page)
            check(page)
            print("Connection dialog smoke tests passed.")
            tabs = browser.new_page(locale="en-US")
            tabs_smoke.check(tabs, page.url, BRIDGE)
            navigation_smoke.check(browser, page.url, BRIDGE)
            projects_smoke.check(browser, page.url, BRIDGE)
            graph_smoke.check(browser, page.url, BRIDGE)
        finally:
            browser.close()
            server.shutdown()


if __name__ == "__main__":
    main()
