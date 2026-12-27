"""Keyboard routes and responsive layout with synthetic repositories only."""
from pathlib import Path
import os

from playwright.sync_api import expect
import tabs_smoke


def check(browser, url, bridge):
    check_folder_input(browser, url, bridge)
    copies = []
    output = os.environ.get("CODEATLAS_UI_SHOTS")
    for ru in (False, True):
        page = browser.new_page(locale="ru-RU" if ru else "fr-FR")
        page.set_default_timeout(4500)
        tabs_smoke.setup(page, bridge + """
          window.removed = [];
          window.demo = [
            {name:"ParcelDemo",root:"/workspace/samples/local/parcel-services/ParcelDemo",
             phase:"ready",auto_update:true,indexed:true,message:"Index ready",elapsed_ms:1480},
            {name:"Checkout",root:"second",phase:"ready",auto_update:false,indexed:true,
             message:"Auto-update off · index ready",elapsed_ms:920}
          ];
          const base = window.__TAURI_INTERNALS__.invoke;
          window.__TAURI_INTERNALS__.invoke = (cmd, args) => {
            if (cmd === 'remove_project') {
              removed.push(args);
              return {closed_active:true};
            }
            if (cmd === 'symbol_vector_mode') return {stable:false,semantic:true};
            return base(cmd,args);
          };
        """)
        page.goto(url)
        loc = page.locator
        lang = "ru" if ru else "en"
        expect(loc("html")).to_have_attribute("lang", lang)
        nav = loc(".sections button")
        nav.nth(4).press("Enter")
        select = loc("main select")
        select.select_option("en" if ru else "ru")
        page.reload()
        expect(loc("html")).to_have_attribute("lang", "en" if ru else "ru")
        nav.nth(4).press("Enter")
        select.select_option(lang)
        nav.nth(1).press("Enter")
        expect(loc(".repo-card")).to_have_count(2)
        for theme in ("light", "dark"):
            if loc("html").get_attribute("data-theme") != theme:
                loc(".app-actions button").first.press("Enter")
            expect(loc("html")).to_have_attribute("data-theme", theme)
            for w, h in [(750, 540), (1024, 768), (1320, 850)]:
                for scale in (1, 1.25, 1.5):
                    # Browser zoom reduces the effective viewport in CSS pixels.
                    page.set_viewport_size(dict(width=int(w / scale), height=int(h / scale)))
                    check_width(page)
                    if output:
                        page.screenshot(path=Path(output) / f"{lang}-{theme}-{w}-{scale}.png")
        page.set_viewport_size(dict(width=500, height=360))
        path = loc(".repo-card .path button").first
        path.press("Enter")
        expect(path.locator(".full-path")).to_be_visible()
        assert page.evaluate("copied === demo[0].root")
        nav.nth(2).press("Enter")
        dialog = page.get_by_role("dialog")
        expect(dialog).to_be_visible()
        expect(dialog.locator(".agent-row").first).to_contain_text("first.json")
        check_width(page)
        page.keyboard.press("Escape")
        loc("input[type=search]").fill("second")
        expect(loc(".repo-card")).to_have_count(1)
        loc(".repo-card .primary").press("Enter")
        tabs = loc(".tabs button")
        tabs.nth(1).press("Enter")
        field = loc(".query-pane:visible input").first
        field.fill("shipping_fee")
        field.press("Enter")
        expect(loc(".query-pane:visible .hit").first).to_contain_text("shipping_fee")
        tabs.nth(2).press("Enter")
        field.fill("Search context")
        field.press("Enter")
        loc(".query-pane:visible .query-actions button").first.press("Enter")
        copies.append(page.evaluate("copied"))
        assert page.evaluate("requests.filter(r => r.cmd==='project_context').map(r=>r.project)") == ["second"]
        check_width(page)
        loc(".tools-toggle").press("Enter")
        loc(".actions summary").press("Enter")
        loc(".actions > button").first.press("Enter")
        expect(loc(".confirm-box code")).to_have_text("second")
        loc(".confirm-box button").last.press("Enter")
        assert page.evaluate("removed") == []
        loc(".actions > button").first.press("Enter")
        check_width(page)
        loc(".confirm-box button").first.press("Enter")
        expect(loc(".tabs")).to_have_count(0)
        assert page.evaluate("removed") == [{"root": "second"}]
        page.close()
    assert copies == ["Search context ACF"] * 2
    print("Keyboard navigation, language persistence, 36 layouts and identical ACF passed.")


def check_width(page):
    if page.viewport_size["width"] <= 900:
        assert page.locator(".side").bounding_box()["width"] == page.viewport_size["width"]
    overflow = page.evaluate("""() => [...document.querySelectorAll(
      'html, body, .app, .side, .main, .home, .tabs, .query-pane, .repo-card, .confirm-box, dialog, .modal-body'
    )].filter(e => e.scrollWidth > e.clientWidth + 1).map(e => e.className || e.tagName)""")
    assert not overflow, (page.viewport_size, overflow)


def check_folder_input(browser, url, bridge):
    for platform, modifier in [("Win32", "Ctrl"), ("MacIntel", "Cmd"), ("Linux x86_64", "Ctrl")]:
        page = browser.new_page(locale="en-US")
        page.add_init_script(bridge + f"""
          Object.defineProperty(navigator, "platform", {{value:{platform!r}}});
          const base = window.__TAURI_INTERNALS__.invoke;
          window.paths = [];
          window.__TAURI_INTERNALS__.invoke = async (cmd,args) => {{
            if (cmd === "recent_projects") return [];
            if (cmd === "plugin:dialog|open") {{
              if (window.failPicker) throw new Error("No folder picker");
              return null;
            }}
            if (cmd === "watch_projects") {{
              paths.push(...args.roots);
              return {{limit:50, skipped:paths.length===1 ? [{{root:args.roots[0],reason:"Unavailable"}}] : []}};
            }}
            return base(cmd,args);
          }};
        """)
        page.goto(url)
        page.locator(".sections").get_by_text("Repositories").press("Enter")
        field = page.get_by_label("Project folder path")
        expect(page.locator(".empty")).to_contain_text(modifier + " + click")
        path = '"/demo/with spaces/"'
        expect(field).to_have_count(0)
        page.get_by_text("+ Add repositories…").click()
        expect(field).to_have_count(0)
        page.evaluate("""path => {
          const data = new DataTransfer();
          data.setData("text/plain", path);
          window.dispatchEvent(new ClipboardEvent("paste", {clipboardData:data}));
        }""", path)
        expect(field).to_have_value(path)
        assert page.evaluate("paths") == []
        field.press("Enter")
        expect(page.locator(".notice")).to_contain_text("Unavailable")
        expect(field).to_have_value(path)
        expect(field).to_be_focused()
        page.get_by_text("+ Add repositories…").press("Space")
        expect(field).to_have_value(path)
        field.press("Enter")
        expect(field).to_have_count(0)
        page.evaluate("window.failPicker = true")
        page.get_by_text("+ Add repositories…").click()
        expect(field).to_be_focused()
        assert page.evaluate("paths") == [path[1:-1]] * 2
        page.close()
