"""Exercise project identity, polling, filtering and partial batch failures in Desktop."""
from playwright.sync_api import expect


def check(browser, url, bridge):
    page = browser.new_page(locale="en-US", viewport={"width": 750, "height": 540})
    page.set_default_timeout(7000)
    page.add_init_script(bridge + """
      const original = window.__TAURI_INTERNALS__.invoke;
      window.rows = Array.from({length: 50}, (_, i) => {
        const root = '/samples/' + (i < 3 ? 'Группа' : 'other') + '/' + 'long'.repeat(12) + i + '/Demo';
        return {root, key:root, name:'Demo', phase:'ready', indexed:true, available:true,
          auto_update:true, watching:true, database_bytes:1048576,
          last:{indexed_at:1000+i, duration_ms:30+i, added:i, modified:1, removed:0}};
      });
      Object.assign(rows[46], {watch_error:'watch limit', watching:false});
      Object.assign(rows[47], {phase:'idle', indexed:false, last:null, watching:false, auto_update:false});
      Object.assign(rows[48], {phase:'indexing', current:1, total:2});
      Object.assign(rows[49], {phase:'error', available:false, watching:false,
        message:'Project path unavailable or changed'});
      window.calls = [];
      window.counts = {pending:0,peak:0,polls:0};
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (cmd==='recent_projects') {
          counts.peak=Math.max(counts.peak, ++counts.pending);
          if (counts.polls===1) await new Promise(resolve=>setTimeout(resolve,1400));
          counts.pending--;
          rows[48].current=++counts.polls;
          return structuredClone(rows);
        }
        if (cmd==='plugin:dialog|open') return ['/extra/first','/extra/second'];
        if (cmd==='watch_projects') return {limit:50, skipped:args.roots.map(root=>({
          root,reason:'Project limit reached (50)'
        }))};
        if (cmd==='set_auto_update' || cmd==='start_index') {
          const row=rows.find(r=>r.root===args.root);
          calls.push([cmd,args.root,args.enabled,args.wait]);
          if(row===rows[1] && calls.length===2) throw 'File is read-only';
          if(cmd==='set_auto_update') {
            row.auto_update=args.enabled;
            row.watching=args.enabled;
            row.watch_error=null;
          }
          return;
        }
        return original(cmd,args);
      };
    """)
    page.goto(url)
    repos = page.locator(".sections button").nth(1)
    repos.click()
    cards = page.locator(".repo-card")
    expect(cards).to_have_count(50)
    expect(cards.first).to_contain_text("+0 / ~1 / −0")
    expect(cards.first).to_contain_text("1 MiB")
    expect(cards.nth(47).locator(".revision")).to_contain_text("Last indexed · —")
    expect(cards.nth(46)).to_contain_text("watch limit")
    expect(cards.nth(49).get_by_text("Open graph")).to_have_count(0)
    pin = cards.nth(36).get_by_text("Pin", exact=True)
    pin.focus()
    home = page.locator(".home")
    top = home.evaluate("e=>e.scrollTop")
    assert top > 0
    page.wait_for_function("counts.polls>=3")
    assert page.evaluate("counts.peak") == 1
    expect(pin).to_be_focused()
    assert home.evaluate("e=>e.scrollTop") == top
    pin.press("Enter")
    expect(cards.first).to_contain_text("Unpin")
    cards.first.get_by_text("Unpin", exact=True).click()
    state = page.get_by_label("Filter by status")
    for opt, n in [("error", 2), ("Paused", 1), ("Updating", 1), ("Never indexed", 1), ("All states", 50)]:
        state.select_option(opt)
        expect(cards).to_have_count(n)
    page.get_by_label("Sort by").select_option("Last indexed")
    expect(cards.first).to_contain_text("+49 /")
    page.get_by_label("Group by folder").check()
    expect(page.locator("h3.parent-folder")).to_have_count(50)
    page.get_by_label("Group by folder").uncheck()
    page.get_by_label("Sort by").select_option("Last opened")
    expect(page.get_by_text("Filtered projects (50)")).to_have_count(0)
    page.get_by_label("Find repository").fill("Группа")
    expect(cards).to_have_count(3)
    page.get_by_text("All projects (50)").click()
    expect(page.locator(".selection")).to_contain_text("Hidden 47")
    page.get_by_text("Filtered projects (3)").click()
    page.get_by_text("Pause (3)", exact=True).click()
    report = page.locator(".batch-result")
    expect(report).to_contain_text("File is read-only")
    targets = page.evaluate("rows.slice(0,3).map(r=>r.root)")
    assert page.evaluate("calls") == [["set_auto_update", root, False, True] for root in targets]
    page.get_by_text("Retry failed projects").click()
    expect(report).to_contain_text("Pause · 1/1")
    assert page.evaluate("calls.slice(3)") == [["set_auto_update", targets[1], False, True]]
    page.get_by_text("Update selected (3)").click()
    expect(report).to_contain_text("Update · 3/3")
    assert page.evaluate("calls.slice(4)") == [["start_index", root, None, True] for root in targets]
    assert page.evaluate("rows.slice(0,3).every(r=>!r.auto_update) && rows.slice(3,46).every(r=>r.watching)")
    page.get_by_text("Resume (3)").click()
    expect(report).to_contain_text("Resume · 3/3")
    assert page.evaluate("calls.slice(7)") == [["set_auto_update", root, True, True] for root in targets]
    page.get_by_label("Find repository").fill("")
    page.get_by_text("Retry watcher", exact=True).click()
    page.wait_for_function("calls.length===11")
    assert page.evaluate("calls.at(-1)[1]===rows[46].root")
    page.get_by_text("+ Add repositories…").click()
    notice = page.locator(".notice")
    for label in ("Project limit · 50", "/extra/first", "/extra/second"):
        expect(notice).to_contain_text(label)
    expect(cards).to_have_count(50)
    page.close()
    print("50 projects, single-flight polling, focus, filters and exact batch targets passed.")
