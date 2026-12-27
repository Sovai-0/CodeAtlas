"""Exercise the graph with deterministic local IPC and real Cytoscape canvases."""
from playwright.sync_api import expect
from tabs_smoke import setup


def check(browser, url, bridge):
    page = browser.new_page(locale="en-US", viewport={"width": 1550, "height": 960})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    setup(page, bridge + """
      const originalGraphInvoke = window.__TAURI_INTERNALS__.invoke;
      window.images = [];
      window.__TAURI_INTERNALS__.invoke = async (cmd, a) => {
        if (cmd === 'save_graph_png') {
          const blob = new Blob([a], {type:'image/png'});
          const image = await createImageBitmap(blob);
          images.push([image.width, image.height, URL.createObjectURL(blob)]);
          image.close();
          return 'exports/view.png';
        }
        if (cmd === 'open_graph_location') {
          if (a.editor !== 'folder') throw 'missing editor';
          window.folder = a.id;
          return;
        }
        return originalGraphInvoke(cmd,a);
      };
    """)
    page.goto(url)
    page.evaluate("""() => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = async (cmd,a) => {
        if (cmd !== 'project_graph') return invoke(cmd,a);
        if (a.center && window.removed) throw 'No indexed node matches';
        window.graphRevision = revision;
        const count = Number(a.query ?? 3);
        const nodes = Array.from({length:count}, (_,i) => ({
          id:i ? 'function-'+i : 'entry-0', name:i ? 'item_'+i : 'entry',
          kind:i===1?'test':'function',language:'Rust',
          span:{path:'src/demo.rs',start_line:i+1,end_line:i+1}
        }));
        const edges = nodes.slice(1).map((n,i)=>({
          kind:a.kind==='tests'?'test':'call', source:n.id, target:nodes[i].id,
          confidence:'resolved', evidence:n.span, reason:'fixture'
        }));
        const unresolved = count === 3 ? Array.from({length:18},(_,i)=>({
          kind:'call',query:'missing_'+i,evidence:nodes[0].span
        })) : [];
        return {nodes,edges,unresolved,truncated:count===180};
      };
    }""")
    page.set_default_timeout(7000)
    page.locator(".sections").get_by_text("Repositories").click()
    page.get_by_text("Open graph", exact=True).first.click()
    graph = page.locator(".graph")
    tab = page.locator(".graphtab")
    legend = tab.locator(".legend")

    def button(name, scope=tab):
        return scope.get_by_role("button", name=name, exact=True)

    def camera():
        return graph.evaluate("""el => {
          const c = el._cyreg.cy;
          return [c.zoom(),c.pan(),c.nodes().map(n=>n.position())];
        }""")

    def loaded(n):
        expect(legend).to_contain_text(f"{n} nodes")
        assert graph.evaluate("el => el._cyreg.cy.edges().length") == max(0, n-1)

    loaded(3)
    tab.get_by_label("Select relationship").select_option("0")
    expect(page.locator(".detail")).to_contain_text("function-1 → entry-0")
    expect(page.locator(".detail")).to_contain_text("fixture")
    page.locator(".tabs").get_by_text("search", exact=True).click()
    field = page.get_by_label("Search query")
    field.fill("entry")
    field.press("Enter")
    page.locator(".hit").first.click()
    detail = page.locator(".detail")
    button("Focus in graph", detail).click()
    loaded(3)
    select = tab.get_by_label("Select node")
    expect(select).to_have_value("entry-0")
    button("Zoom out").click()
    button("Center selected").click()
    before = camera()
    button("Who calls this?").click()
    loaded(3)
    expect(tab.locator(".graph-focus")).to_contain_text("Direct callers in view · 1")
    button("Which tests?").click()
    loaded(3)
    select.select_option("function-1")
    expect(detail).to_contain_text("item_1")
    for kind in ("calls", "architecture"):
        button("Back").click()
        loaded(3)
        expect(tab.get_by_label("Graph view")).to_have_value(kind)
    assert before == camera()
    expect(select).to_have_value("entry-0")
    button("Forward").click()
    loaded(3)
    button("Back").click()
    loaded(3)
    assert before == camera()
    layouts = graph.get_attribute("data-layouts")
    page.locator(".app-actions").get_by_text("Dark theme", exact=True).click()
    select.select_option("function-1")
    button("Copy file:line", detail).click()
    page.wait_for_function("window.copied==='src/demo.rs:2'")
    button("Open at line 2", detail).click()
    expect(detail).to_contain_text("missing editor")
    button("Open folder", detail).click()
    page.wait_for_function("window.folder==='function-1'")
    page.evaluate("revision++")
    page.wait_for_function("window.graphRevision===revision")
    expect(tab.locator(".overlay")).to_have_count(0)
    assert before == camera() and layouts == graph.get_attribute("data-layouts")
    legend.get_by_text("18 unresolved").click()
    expect(legend).to_contain_text("Showing 15 of 18")
    button("Show all").click()
    expect(legend.locator("li")).to_have_count(18)
    legend.get_by_text("18 unresolved").click()
    button("Full screen").click()
    button("Saved views").click()
    tab.get_by_label("View name").fill("demo")
    button("Save").click()
    expect(button("demo")).to_be_visible()
    page.keyboard.press("Escape")
    expect(button("Exit full screen")).to_be_visible()
    page.keyboard.press("Escape")
    expect(button("Full screen")).to_be_visible()
    button("Fit").click()
    point = graph.evaluate("el => el._cyreg.cy.nodes()[0].renderedPosition()")
    graph.click(position=point, button="right")
    expect(tab.locator(".graph-menu")).to_be_visible()
    page.keyboard.press("Escape")
    page.evaluate("window.removed=true")
    button("Saved views").click()
    button("demo").click()
    button("Return to overview").click()
    loaded(3)
    for count in (0, 1, 180, 500):
        field = tab.get_by_label("Graph search")
        field.fill(str(count))
        button("Search").click()
        loaded(count)
        if count == 0:
            expect(tab).to_contain_text("No matches")
        elif count == 1:
            expect(tab).to_contain_text("No links here")
        elif count == 180:
            expect(tab).to_contain_text("Partial graph")
            button("Raise to 500").click()
            loaded(count)
        print("Graph nodes, layout ms", count, graph.get_attribute("data-layout-ms") if count else "-")
    for _ in range(8):
        button("Zoom in").click()
    button("PNG").click()
    for index, label in enumerate(("Current frame", "Whole loaded graph")):
        button(label).click()
        page.wait_for_function("n=>images.length===n", arg=index+1)
        expect(tab).to_contain_text("exports/view.png")
    sizes = page.evaluate("images.map(i=>i.slice(0,2))")
    assert sizes[1][0] > sizes[0][0] > 100 and sizes[1][1] > sizes[0][1] > 100
    print("Graph navigation, refresh, selection and PNG passed", sizes)
    assert not errors, errors
    page.close()
