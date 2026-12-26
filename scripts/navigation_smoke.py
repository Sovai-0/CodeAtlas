"""Keyboard routes and responsive layout with synthetic repositories only."""
from pathlib import Path
import os

from playwright.sync_api import expect
import tabs_smoke


def check(browser, url, bridge):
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
