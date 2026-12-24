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
    if (cmd === "recent_projects") return [{name: "Sample", root: "sample"}];
    if (cmd === "open_project") return args.root;
    if (cmd === "project_status") return {phase: "idle"};
    if (cmd === "check_mcp_server") {
      if (args.client !== "first" || args.revision !== "start") throw "Wrong settings";
      if (window.outcome === "failure") throw "CLI missing";
      if (window.outcome === "wait") return new Promise(resolve => {
        window.finishCheck = () => resolve({state:"responding",version:"obsolete",count:7});
      });
      return {state:window.outcome, version:"0.5.0", count:7, binary:"codeatlas", ms:42};
    }
    if (cmd === "agent_setup_status") {
      const action = reads.shift();
      if (action === "deny") throw "Access denied";
      if (action === "wait") return new Promise(resolve => {
        window.finishRead = () => resolve({...info, path: {install_entry: "obsolete"}});
      });
      return structuredClone(args?.client ? info.clients.find(c => c.id === args.client).config : info);
    }
    if (cmd === "add_cli_to_path") {
      writes.push("path");
      return new Promise(resolve => { window.finishWrite = () => resolve({updated: true}); });
    }
    if (cmd === "connect_agent_clients" || cmd === "install_global_guide") {
      const key = cmd + ":" + (args.client || args.target);
      writes.push(key);
      if (key.endsWith(":second") && writes.filter(v => v === key).length === 1)
        throw "File is read-only";
      return [{configured: true, updated: true}];
    }
    throw new Error("Unexpected command " + cmd);
  }
};
"""


def check(page):
    opener = page.get_by_role("button", name="Connect Agents & CLI", exact=True)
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
        ("Connect all detected", "connect_agent_clients"),
        ("Add to all detected", "install_global_guide"),
    ]:
        page.evaluate("writes.length = 0")
        button(label).click()
        expect(dialog.locator(".toast-banner")).to_contain_text("first")
        expect(alert).to_contain_text("second")
        expect(alert).to_contain_text("File is read-only")
        page.evaluate("reads.push('deny')")
        button("Retry failed").click()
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
    expect(button("Check server")).to_be_disabled()
    page.keyboard.press("Escape")
    page.locator(".recent").click()
    connect = page.get_by_role("button", name="Connect MCP", exact=True)
    connect.click()
    row = dialog.locator(".mcp-row").first
    for outcome, result in [("timeout", "Timeout"), ("failure", "CLI missing"), ("responding", "7 tools")]:
        page.evaluate("value => window.outcome = value", outcome)
        button("Check server").click()
        expect(row).to_contain_text(result)
        expect(row).to_contain_text("Agent · No activity data")
    page.evaluate("mockInfo.clients[0].config.revision = 'external'")
    expect(row).to_contain_text("Not checked", timeout=7000)
    page.evaluate("mockInfo.clients[0].config.revision = 'start'")
    button("Reload settings").click()
    expect(row).to_contain_text("Not checked")
    page.evaluate("window.outcome = 'wait'")
    button("Check server").click()
    expect(row).to_contain_text("Checking…")
    page.keyboard.press("Escape")
    connect.click()
    page.evaluate("finishCheck()")
    expect(row).to_contain_text("Not checked")
    expect(row).not_to_contain_text("obsolete")


def main():
    dist = Path(__file__).resolve().parents[1] / "ui" / "dist"
    handler = partial(SimpleHTTPRequestHandler, directory=str(dist))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch()
        try:
            page = browser.new_page(viewport={"width": 750, "height": 540})
            page.add_init_script(BRIDGE)
            page.goto(f"http://127.0.0.1:{server.server_port}")
            check(page)
            print("Connection dialog smoke tests passed.")
        finally:
            browser.close()
            server.shutdown()


if __name__ == "__main__":
    main()
