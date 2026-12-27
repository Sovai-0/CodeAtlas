"""Exercise the desktop query tabs with deterministic IPC delays and two roots."""
from playwright.sync_api import expect


def setup(page, bridge):
    page.add_init_script(bridge + """
    const original = window.__TAURI_INTERNALS__.invoke;
    window.revision = 1;
    window.requests = [];
    window.done = [];
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === 'recent_projects') return window.demo || ['first','second'].map(root => ({root, name:root}));
      if (cmd === 'open_project') return window.project = args.root;
      if (cmd === 'close_project') return;
      if (cmd === 'project_status') return {phase:'ready'};
      if (cmd === 'project_overview') return {revision, root:project, name:project, languages:{}, coverage:{},
        indexed_at:1, files:1, symbols:1, edges:0, unresolved:0};
      if (!['project_search','project_context','project_source','project_graph'].includes(cmd))
        return original(cmd,args);
      requests.push({cmd,...args});
      if (args.project !== project) throw 'unexpected project';
      if (cmd === 'project_graph') return {nodes:[],edges:[],unresolved:[]};
      if (cmd === 'project_source') return {...args,text:args.path,start_line:1,language:'Rust'};
      const {query, maxTokens} = args;
      const rev = revision;
      const wait = query.startsWith('slow') ? 800 : 100;
      await new Promise(resolve => setTimeout(resolve,wait));
      done.push(query);
      if (query === 'failure' && requests.filter(r=>r.query===query && r.cmd===cmd).length===1)
        throw 'Test failure';
      const hits = query === 'empty' ? [] : Array.from({length:30}, (_,i) => {
        const name = query + '-' + i;
        const evidence = {path:name+'.rs', start_line:1, end_line:2};
        return {node:{id:name,name,kind:'function',span:evidence}, evidence,snippet:'fn '+name,
          score:1,reason:query==='fresh'?'sem+graph':'exact'};
      });
      return cmd === 'project_search' ? hits :
        {hits,query,acf:query+' ACF',revision:rev,indexed_at:1,estimated_tokens:15,max_tokens:maxTokens};
    };
    Object.defineProperty(navigator,'clipboard',{value:{writeText:async value=>{
      if(window.denyCopy) throw Error('denied');
      window.copied=value;
    }}});
    """)


def check(page, url, bridge):
    setup(page, bridge)
    page.goto(url)
    page.set_default_timeout(5000)

    def tab(name):
        page.locator(".tabs button").get_by_text(name, exact=True).click()

    def calls(name):
        return page.evaluate("name => requests.filter(r => r.cmd === 'project_'+name)", name)

    def submit(field, query):
        field.fill(query)
        field.press("Enter")

    page.locator(".sections").get_by_text("Repositories").click()
    page.get_by_text("Open graph", exact=True).first.click()
    expect(page.get_by_text("No nodes for this view.")).to_be_visible()
    page.get_by_text("Filters", exact=True).click()
    for label, bad, valid in [("Depth", ["", "0", "1.5", "5"], "4"),
                              ("Limit", ["", "9", "15", "33.5", "510"], "500")]:
        field = page.get_by_label(label, exact=True)
        n = len(calls("graph"))
        for value in bad:
            field.fill(value)
            page.get_by_label("Graph search").press("Enter")
            expect(page.get_by_text("Depth must be", exact=False)).to_be_visible()
        field.fill(valid)
        page.wait_for_function("n=>requests.filter(r=>r.cmd==='project_graph').length>n", arg=n)
        assert len(calls("graph")) == n + 1 and calls("graph")[-1][label.lower()] == int(valid)
    tab("search")
    search = page.get_by_label("Search query")
    pane = page.locator(".query-pane:visible")
    submit(search, "slow-search")
    search.press("Enter")
    expect(pane).to_contain_text("Searching")
    submit(search, "latest")
    expect(pane).to_contain_text("latest-0")
    page.wait_for_function("done.includes('slow-search')")
    expect(pane).not_to_contain_text("slow-search")
    assert len(calls("search")) == 2
    pane.locator(".hit").first.click()
    expect(page.locator(".detail")).to_contain_text("latest-0.rs")
    search.fill("edited")
    expect(pane).to_contain_text("Results for “latest”")
    pane.evaluate("el=>el.scrollTop=220")
    tab("context")
    budget = page.get_by_label("BPE budget")
    task = page.get_by_label("Context task")
    expect(budget).to_have_value("1200")
    assert budget.evaluate("el=>el.checkValidity()")
    task.fill("sample")
    for value in ["", "0", "200", "275", "1200.5", "100050"]:
        budget.fill(value)
        task.press("Enter")
        budget.press("Enter")
        expect(pane.locator("button.primary")).to_be_disabled()
        assert not calls("context")
    for value in ["250", "1200", "100000"]:
        budget.fill(value)
        task.press("Enter")
        expect(pane).to_contain_text("15/" + value)
        assert calls("context")[-1]["maxTokens"] == int(value)
    submit(task, "slow-context")
    submit(task, "winner")
    page.wait_for_function("done.includes('slow-context')")
    expect(pane).to_contain_text("winner ACF")
    assert len(calls("context")) == 5
    for fmt in ["ACF", "JSON"]:
        button = pane.get_by_text("Copy " + fmt, exact=True)
        page.evaluate("window.denyCopy=false")
        button.click()
        expect(pane.get_by_role("status")).to_contain_text("Copied")
        copied = page.evaluate("window.copied")
        assert "winner ACF" in copied
        page.evaluate("window.denyCopy=true")
        button.click()
        expect(pane.locator("textarea")).to_have_value(copied)
    pane.locator(".hit").first.click()
    expect(page.locator(".detail")).to_contain_text("winner-0.rs")
    pane.evaluate("el=>el.scrollTop=240")
    tab("graph")
    expect(page.get_by_label("Depth", exact=True)).to_have_value("4")
    tab("search")
    expect(search).to_have_value("edited")
    expect(page.locator(".detail")).to_contain_text("latest-0.rs")
    assert pane.evaluate("el=>el.scrollTop") == 220
    tab("context")
    expect(budget).to_have_value("100000")
    expect(task).to_have_value("winner")
    assert pane.evaluate("el=>el.scrollTop") == 240
    assert [len(calls(k)) for k in ["search","context","source","graph"]] == [2,5,2,3]
    page.evaluate("window.revision++")
    expect(pane).to_contain_text("Index changed")
    pane.get_by_text("Refresh", exact=True).click()
    expect(pane).to_contain_text("rev 2")
    assert len(calls("context")) == 6
    tab("search")
    expect(pane).to_contain_text("Index changed")
    pane.get_by_text("Restore input").click()
    expect(search).to_have_value("latest")
    expect(pane.get_by_text("Refresh", exact=True)).to_be_enabled()
    assert len(calls("search")) == 2
    for name, field in [("search",search),("context",task)]:
        tab(name)
        submit(field, "empty")
        expect(pane).to_contain_text("No results.")
        submit(field, "failure")
        expect(pane.get_by_role("alert")).to_contain_text("Test failure")
        pane.get_by_text("Retry", exact=True).click()
        expect(pane).to_contain_text("failure-0")
        submit(field, "slow-" + name + "-first")
    page.locator(".sections").get_by_text("Repositories").click()
    page.get_by_text("Open graph", exact=True).last.click()
    expect(page.locator(".tabs .on")).to_have_text("graph")
    page.wait_for_function("done.includes('slow-context-first') && done.includes('slow-search-first')")
    for name, field in [("search",search),("context",task)]:
        tab(name)
        expect(field).to_have_value("")
        expect(pane.locator(".hit")).to_have_count(0)
        expect(page.locator(".detail")).to_have_count(0)
    expect(budget).to_have_value("1200")
    submit(task, "fresh")
    expect(pane).to_contain_text("fresh ACF")
    assert calls("context")[-1]["project"] == "second"
    expect(pane).to_contain_text("highest relative score")
    expect(pane).to_contain_text("Weak evidence")
    expect(pane).to_contain_text("semantic similarity + graph link")
    pane.get_by_label("Exact symbol name").fill("resolve")
    pane.get_by_text("Find exact symbol").click()
    expect(pane).to_contain_text("resolve-0.rs")
    assert calls("search")[-1]["exact"] and calls("search")[-1]["project"] == "second"
    expect(pane).to_contain_text("fresh ACF")
    assert "winner" not in page.evaluate("JSON.stringify([localStorage,sessionStorage])")
    print("Query tabs, revision, graph input, clipboard and project isolation passed.")
