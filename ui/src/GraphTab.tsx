import { lazy, memo, Suspense, useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import { tr } from "./i18n";
import { validNumber } from "./QueryPane";
import type * as T from "./types";
import type { Camera, Controls } from "./GraphView";

const GraphView = lazy(() => import("./GraphView"));
const kinds: T.GraphKind[] = ["files", "dependencies", "calls", "architecture", "dataflow", "api", "impact", "tests"];
const questions = {
  calls: "Who calls this?",
  impact: "What would change?",
  tests: "Which tests?",
};
const groupNames: Record<string, string> = { module: "By module", directory: "By directory", language: "By language" };
const levels = { explicit: "Explicit", resolved: "Resolved", inferred: "Inferred" };

function Questions({ go, disabled }: { go: (kind: T.GraphKind) => void; disabled?: boolean }) {
  return <>{Object.entries(questions).map(([kind, label]) =>
    <button key={kind} disabled={disabled} onClick={() => go(kind as T.GraphKind)}>{tr(label)}</button>)}</>;
}

export function NodeActions({ project, node, go }: {
  project: string; node: T.GraphNode; go: (kind: T.GraphKind) => void;
}) {
  const [editor, setEditor] = useState(() => localStorage.getItem("graph.editor") ?? "code");
  const [note, setNote] = useState("");
  const copy = (text: string) => navigator.clipboard.writeText(text)
    .then(() => setNote(tr("Copied"))).catch(e => setNote(errMsg(e)));
  const open = (choice: string) => api.openLocation(project, node.id, choice)
    .then(() => setNote("")).catch(e => setNote(tr("Cannot open location. Try the folder.") + " " + errMsg(e)));
  const { path, start_line } = node.span;
  return <div className="graph-actions">
    <button onClick={() => go("architecture")}>{tr("Focus in graph")}</button>
    <Questions go={go} />
    {path && node.kind !== "module" && <>
      <select aria-label={tr("Editor")} value={editor} onChange={e => {
        localStorage.setItem("graph.editor", e.target.value); setEditor(e.target.value);
      }}><option value="code">VS Code</option><option value="cursor">Cursor</option></select>
      <button onClick={() => open(editor)}>{tr("Open at line")} {start_line}</button>
      <button onClick={() => open("folder")}>{tr("Open folder")}</button>
    </>}
    {path && <>
      <button onClick={() => copy(path)}>{tr("Copy path")}</button>
      <button onClick={() => copy(path + ":" + start_line)}>{tr("Copy file:line")}</button>
    </>}
    {note && <span role="status">{note}</span>}
  </div>;
}

type View = { req: T.GraphRequest; selected?: string; camera?: Camera };
const overviewView = (): View => ({ req: { kind: "architecture" } });
type History = { back: View[]; current: View; next: View[] };
// Session-only navigation. Only explicitly named queries are written to local storage.
const sessions = new Map<string, History>();
type Saved = { name: string; req: T.GraphRequest };
function readViews(key: string): Saved[] {
  try {
    const list = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(list) ? list.filter(v => typeof v?.name === "string" && kinds.includes(v.req?.kind)) : [];
  } catch { return []; }
}

// Avoid rebuilding up to 3,000 options on every status poll or search keystroke.
const RelationshipOptions = memo(function RelationshipOptions({ graph }: { graph: T.GraphData }) {
  const names = new Map(graph.nodes.map(n => [n.id, n.name]));
  return <>{graph.edges.map((edge, i) => <option key={i} value={i}>
    {names.get(edge.source)} → {names.get(edge.target)} · {edge.kind} · {edge.evidence.path}:{edge.evidence.start_line}
  </option>)}</>;
});

interface Props {
  root: string; visible: boolean; overview: T.Overview | null; dark: boolean; selected?: string;
  focus: { id: string; kind: T.GraphKind } | null;
  onSelect: (n: T.GraphNode) => void; onEdge: (e: T.GraphEdge) => void;
  onClear: () => void; onSource: (span: T.Span) => void;
}

export function GraphTab(props: Props) {
  const { root, visible, overview, dark, selected, focus, onSelect, onEdge, onSource } = props;
  const controls = useRef<Controls>(null);
  const [history] = useState<History>(() => sessions.get(root) ?? { back: [], current: overviewView(), next: [] });
  const [view, setView] = useState(history.current);
  const { req } = view;
  const [filter, setFilter] = useState(req.query ?? "");
  const [depth, setDepth] = useState(String(req.depth ?? 1));
  const [limit, setLimit] = useState(String(req.limit ?? 180));
  const valid = validNumber(depth, 1, 4, 1) && validNumber(limit, 10, 500, 10);
  const [result, setResult] = useState<{ view: View; revision: number; graph: T.GraphData }>();
  const [failure, setFailure] = useState("");
  const [missing, setMissing] = useState(false);
  const [full, setFull] = useState(false);
  const [filters, setFilters] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [menu, setMenu] = useState<{ node: T.GraphNode; x: number; y: number }>();
  const [dialog, setDialog] = useState<"views" | "path" | "png">();
  const [note, setNote] = useState("");
  const viewsKey = "graph.views:" + root;
  const [saved, setSaved] = useState(() => readViews(viewsKey));
  const [name, setName] = useState("");
  const [exporting, setExporting] = useState(false);
  const revision = overview?.revision;
  const graph = result?.view === view && overview ? result.graph : undefined;
  const loading = overview && (!graph || result?.revision !== revision) && !failure && valid;
  const node = graph?.nodes.find(n => n.id === selected);
  const latest = useRef(props);
  latest.current = props;
  const capture = (): View => graph
    ? { req, selected: latest.current.selected, camera: controls.current?.snapshot() }
    : history.current;
  const currentCapture = useRef(capture);
  currentCapture.current = capture;
  useLayoutEffect(() => () => {
    history.current = currentCapture.current();
    sessions.delete(root);
    sessions.set(root, history);
    if (sessions.size > 10) sessions.delete(sessions.keys().next().value!);
  }, [history, root]);

  function visit(target: View, direction: "back" | "next" | "new" | "retry" = "new") {
    if (direction !== "retry") {
      const stack = direction === "back" ? history.next : history.back;
      stack.push(capture());
      if (stack.length > 30) stack.shift();
      if (direction === "new") history.next = [];
    }
    history.current = target;
    setView(target);
    setFilter(target.req.query ?? "");
    setDepth(String(target.req.depth ?? 1));
    setLimit(String(target.req.limit ?? 180));
    setMissing(false); setFailure(""); setMenu(undefined); setDialog(undefined); setExpanded(false);
    props.onClear();
  }
  const reset = () => visit(overviewView());
  const change = (patch: Partial<T.GraphRequest>) => visit({ req: { ...req, ...patch }, selected: selected ?? view.selected });
  const center = (id: string, kind: T.GraphKind) => visit({ req: { kind, center: id }, selected: id });
  useEffect(() => {
    if (focus) center(focus.id, focus.kind);
  }, [focus]);

  useEffect(() => {
    if (!visible || revision === undefined || !valid || (graph && result?.revision === revision)) return;
    let active = true;
    const timer = setTimeout(() => {
      api.graph(root, { ...req, depth: req.depth ?? 1, limit: req.limit ?? 180 }).then(data => {
        if (!active) return;
        const id = graph ? latest.current.selected : view.selected;
        const restored = data.nodes.find(n => n.id === id);
        setResult({ view, revision, graph: data });
        setFailure("");
        setMissing(Boolean(id && !restored));
        if (restored && !graph) latest.current.onSelect(restored);
        if (id && !restored) latest.current.onClear();
      }).catch(e => {
        if (!active) return;
        setFailure(errMsg(e));
        if (req.center && errMsg(e).includes("No indexed node")) {
          setMissing(true); latest.current.onClear();
        }
      });
    }, result ? 180 : 0);
    return () => { active = false; clearTimeout(timer); };
  }, [visible, revision, root, view, valid, result]);

  useEffect(() => {
    if (!visible) { setFull(false); setMenu(undefined); setDialog(undefined); return; }
    function escape(e: KeyboardEvent) {
      if (e.key !== "Escape" || document.querySelector("dialog[open]")) return;
      if (menu) setMenu(undefined); else setFull(false);
    }
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [visible, menu]);

  function save(list: Saved[]) {
    try { localStorage.setItem(viewsKey, JSON.stringify(list)); setSaved(list); setName(""); }
    catch (e) { setNote(errMsg(e)); }
  }
  async function exportPng(all: boolean) {
    setExporting(true);
    try {
      const path = await api.saveGraph(await controls.current!.png(all));
      if (path) setNote(tr("Saved to") + " " + path);
    } catch (e) { setNote(errMsg(e)); }
    finally { setExporting(false); }
  }
  function numeric(d: string, l: string) {
    setDepth(d); setLimit(l);
    if (validNumber(d, 1, 4, 1) && validNumber(l, 10, 500, 10)) change({ depth: Number(d), limit: Number(l) });
  }
  const active = [req.language, req.confidence && tr(levels[req.confidence]), req.group && tr(groupNames[req.group]),
    depth !== "1" && tr("Depth") + " " + depth, limit !== "180" && tr("Limit") + " " + limit].filter(Boolean);
  const show = (which: typeof dialog) => { setNote(""); setDialog(which); };
  const callers = graph?.edges.filter(e => e.kind === "call" && e.target === req.center) ?? [];
  const ready = !!graph?.nodes.length && !loading && !failure;
  if (!visible && !result) return null;
  return <div className={"graphtab" + (full && visible ? " graph-full" : "")} style={visible ? undefined : { display: "none" }}>
    <div className="graph-tools">
      <form className="graph-actions" onSubmit={e => {
        e.preventDefault();
        if (valid) visit({ req: { ...req, query: filter.trim() || undefined, center: undefined } });
      }}>
        <button type="button" disabled={!history.back.length} onClick={() => visit(history.back.pop()!, "back")}>{tr("Back")}</button>
        <button type="button" disabled={!history.next.length} onClick={() => visit(history.next.pop()!, "next")}>{tr("Forward")}</button>
        <input className="grow" aria-label={tr("Graph search")} placeholder={tr("Find in graph…")} value={filter} onChange={e => setFilter(e.target.value)} />
        <button className="primary" disabled={!valid}>{tr("Search")}</button>
        <select aria-label={tr("Graph view")} value={req.kind} onChange={e => change({ kind: e.target.value as T.GraphKind })}>
          {kinds.map(k => <option key={k} value={k}>{tr(k)}</option>)}
        </select>
        <button type="button" onClick={reset}>{tr("Reset graph")}</button>
      </form>
      <div className="graph-actions">
        <Questions disabled={!node} go={kind => center(node!.id, kind)} />
        <button onClick={() => show("path")} disabled={!overview}>{tr("How are two nodes linked?")}</button>
        <button aria-expanded={filters} onClick={() => setFilters(!filters)}>{tr("Filters")}</button>
        <button onClick={() => show("views")}>{tr("Saved views")}</button>
        <button disabled={!ready || exporting} onClick={() => show("png")}>PNG</button>
      </div>
      {filters && <div className="graph-filters">
        <label>{tr("Only nodes in this language")}
          <select aria-label={tr("Language")} value={req.language ?? ""} onChange={e => change({ language: e.target.value || undefined })}>
            <option value="">{tr("all languages")}</option>{Object.keys(overview?.languages ?? {}).map(l => <option key={l}>{l}</option>)}
          </select>
        </label>
        <label>{tr("Filter edges by evidence")}
          <select aria-label={tr("Evidence level")} value={req.confidence ?? ""} onChange={e => change({ confidence: e.target.value as T.Confidence || undefined })}>
            <option value="">{tr("Any confidence")}</option>{Object.entries(levels).map(([k,v]) => <option key={k} value={k}>{tr(v)}</option>)}
          </select>
        </label>
        <label>{tr("Group related nodes visually")}
          <select aria-label={tr("Group nodes")} value={req.group ?? ""} onChange={e => change({ group: e.target.value || undefined })}>
            <option value="">{tr("No groups")}</option>{Object.entries(groupNames).map(([k,v]) => <option key={k} value={k}>{tr(v)}</option>)}
          </select>
        </label>
        <label>{tr("Steps from a seed")}<input aria-label={tr("Depth")} type="number" required min={1} max={4} value={depth} onChange={e => numeric(e.target.value, limit)} /></label>
        <label>{tr("Maximum nodes")}<input aria-label={tr("Limit")} type="number" required min={10} max={500} step={10} value={limit} onChange={e => numeric(depth, e.target.value)} /></label>
      </div>}
      {!!active.length && <div className="graph-actions">{active.join(" · ")}
        <button onClick={() => visit({ req: { kind: req.kind, center: req.center, query: req.query }, selected })}>{tr("Clear filters")}</button>
      </div>}
      {!valid && <div className="notice">{tr("Depth must be 1–4. Limit must be 10–500 in steps of 10.")}</div>}
      {missing && <div role="alert">{tr("Node no longer in this view.")} <button onClick={reset}>{tr("Return to overview")}</button></div>}
      {failure && !missing && <div role="alert">{failure} <button onClick={() => visit({ ...view }, "retry")}>{tr("Retry")}</button></div>}
      {ready && req.center && <div className="graph-focus">
        {tr("Focus")} · {req.center}
        {req.kind === "calls" && <details open={callers.length > 0 && callers.length <= 3}>
          <summary>{tr("Direct callers in view")} · {callers.length}</summary>
          {callers.map((edge,i) => <button key={i} onClick={() => onEdge(edge)}>
            {graph?.nodes.find(n => n.id === edge.source)?.name ?? edge.source} · {edge.evidence.path}:{edge.evidence.start_line}
          </button>)}
        </details>}
      </div>}
      {graph?.truncated && <div className="notice">
        {tr("Partial graph. Narrow the search or raise the node limit.")} {limit} {tr("nodes ·")} {Number(req.limit ?? 180)*6} {tr("edges")}
        {Number(limit) < 500 && <button onClick={() => numeric(depth, "500")}>{tr("Raise to 500")}</button>}
      </div>}
    </div>
    <div className="graph-actions camera">
      <select aria-label={tr("Select node")} value={node?.id ?? ""} onChange={e => {
        const match = graph?.nodes.find(n => n.id === e.target.value);
        if (match) onSelect(match);
      }}>
        <option value="" disabled>{tr("Select node")}</option>
        {graph?.nodes.map(n => <option key={n.id} value={n.id}>{n.name} · {n.span.path}:{n.span.start_line}</option>)}
      </select>
      <select aria-label={tr("Select relationship")} value="" disabled={!graph?.edges.length} onChange={e => {
        const edge = graph?.edges[Number(e.target.value)];
        if (edge) onEdge(edge);
      }}>
        <option value="" disabled>{tr("Select relationship")} ({graph?.edges.length ?? 0})</option>
        {graph && <RelationshipOptions graph={graph} />}
      </select>
      <button disabled={!ready} aria-label={tr("Zoom out")} onClick={() => controls.current?.zoom(.8)}>−</button>
      <button disabled={!ready} aria-label={tr("Zoom in")} onClick={() => controls.current?.zoom(1.25)}>+</button>
      <button disabled={!ready} onClick={() => controls.current?.fit()}>{tr("Fit")}</button>
      <button disabled={!node} onClick={() => controls.current?.center(node!.id)}>{tr("Center selected")}</button>
      <button disabled={!ready} onClick={() => controls.current?.reset()}>{tr("Reset camera")}</button>
      <button onClick={() => setFull(!full)}>{tr(full ? "Exit full screen" : "Full screen")}</button>
    </div>
    <div className="graphwrap">
      {loading && <div className="overlay">{tr("Loading…")}</div>}
      {!overview && <div className="overlay">{tr("Index the project to explore its graph.")}</div>}
      {graph && !loading && !failure && !graph.edges.length && <div className="overlay">
        {!graph.nodes.length && <span>{tr("No nodes for this view.")} </span>}
        {tr(!graph.nodes.length && (req.query || active.length) ? "No matches. Change the query or filters." : "No links here. Try another view or increase depth.")}
        <button onClick={() => setFilters(true)}>{tr("Adjust filters")}</button>
      </div>}
      <div style={{ visibility: graph && !failure ? "visible" : "hidden" }}>
        <Suspense fallback={<div className="overlay">{tr("Loading graph…")}</div>}>
          <GraphView controls={controls} data={overview && !failure ? result?.graph ?? null : null} view={result?.view ?? view}
            selected={selected} dark={dark} onSelect={onSelect} onExpand={n => center(n.id, req.kind)} onEdge={onEdge}
            onMenu={(node, point) => { onSelect(node); setMenu({ node, ...point }); }} />
        </Suspense>
      </div>
      {graph && <div className="legend">
        {tr("In view")} · {graph.nodes.length} {tr("nodes ·")} {graph.edges.length} {tr("edges")}
        <details><summary>{tr("Legend")}</summary>
          <p>{tr("Blue squares are files, purple squares are modules. Pink diamonds are tests.")}</p>
          <p>{tr("Circles show functions and methods in green, types in orange and other nodes in grey.")}</p>
          <p>{tr("Arrows point from source to target. Solid lines are explicit or resolved (lighter). Dashes indicate inference.")}</p>
          <p>{tr("Overview starts from up to 80 nodes, search from 40, file focus adds up to 30 symbols.")}</p>
          {tr("— click: source, double-click: focus")}
        </details>
        {!!graph.unresolved.length && <details>
          <summary>{graph.unresolved.length} {tr("unresolved")}</summary>
          {tr("No matching node for this reference. Up to 20 references are returned.")}
          <p>{tr("Showing")} {expanded ? graph.unresolved.length : Math.min(15, graph.unresolved.length)} {tr("of")} {graph.unresolved.length}
            {graph.unresolved.length > 15 && <button onClick={() => setExpanded(!expanded)}>{tr(expanded ? "Show less" : "Show all")}</button>}</p>
          <ul>{graph.unresolved.slice(0, expanded ? undefined : 15).map((item,i) => <li key={i}>
            {item.kind} · {item.operation} {item.query} <button onClick={() => onSource(item.evidence)}>{item.evidence.path}:{item.evidence.start_line}</button>
          </li>)}</ul>
        </details>}
      </div>}
    </div>
    {menu && <div className="graph-scrim" onClick={() => setMenu(undefined)}>
      <div className="graph-menu" style={{ left: Math.max(0, Math.min(menu.x, innerWidth - 340)), top: Math.max(0, Math.min(menu.y, innerHeight - 300)) }}
        onClick={e => e.stopPropagation()}>
        <button autoFocus onClick={() => setMenu(undefined)}>{tr("Close")}</button> {menu.node.name}
        <NodeActions key={menu.node.id} project={root} node={menu.node} go={kind => center(menu.node.id, kind)} />
      </div>
    </div>}
    {dialog && <dialog className="graph-dialog" ref={el => { if (el && !el.open) el.showModal(); }} onCancel={() => setDialog(undefined)}>
      <button className="x" aria-label={tr("Close")} onClick={() => setDialog(undefined)}>×</button>
      {dialog === "path" && <PathForm root={root} revision={revision} nodes={graph?.nodes ?? []} start={selected ?? req.center}
        pick={id => center(id, req.kind)} />}
      {dialog === "views" && <>
        <h3>{tr("Saved views")}</h3>
        <p>{tr("Store query, filters and focus locally. No graph snapshot.")}</p>
        <form className="graph-actions" onSubmit={e => { e.preventDefault(); save([...saved, { name: name.trim(), req }]); }}>
          <input aria-label={tr("View name")} value={name} maxLength={80} onChange={e => setName(e.target.value)} />
          <button disabled={!valid || !name.trim() || saved.some(s => s.name === name.trim())}>{tr("Save")}</button>
        </form>
        {saved.map(s => <div className="graph-actions" key={s.name}>
          <button onClick={() => visit({ req: s.req, selected: s.req.center })}>{s.name}</button>
          <button onClick={() => save(saved.filter(v => v !== s))}>{tr("Delete")}</button>
        </div>)}
      </>}
      {dialog === "png" && <>
        <h3>PNG</h3>
        <p>{tr("Visible names may be private. Choose a new file in the save dialog.")}</p>
        {graph?.truncated && <p>{tr("Partial graph. Narrow the search or raise the node limit.")}</p>}
        <div className="graph-actions">
          <button disabled={exporting || !ready} onClick={() => exportPng(false)}>{tr("Current frame")}</button>
          <button disabled={exporting || !ready} onClick={() => exportPng(true)}>{tr("Whole loaded graph")}</button>
        </div>
      </>}
      {note && <p role="status">{note}</p>}
    </dialog>}
  </div>;
}

function PathForm({ root, revision, nodes, start, pick }: {
  root: string; revision?: number; nodes: T.GraphNode[]; start?: string; pick: (id: string) => void;
}) {
  const [from, setFrom] = useState(start ?? "");
  const [to, setTo] = useState("");
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState("");
  const [result, setResult] = useState<[number, T.GraphPath | null]>();
  const path = result?.[1];
  async function run() {
    setPending(true); setResult(undefined); setFailure("");
    try { setResult(await api.graphPath(root, from.trim(), to.trim())); }
    catch (e) { setFailure(errMsg(e)); }
    finally { setPending(false); }
  }
  return <>
    <h3>{tr("How are two nodes linked?")}</h3>
    <p>{tr("Enter a name, file#symbol or ID. Searches the index in both directions up to six steps, ignoring view filters.")}</p>
    <form onSubmit={e => { e.preventDefault(); void run(); }}>
      <datalist id="graph-nodes">{nodes.map(n => <option key={n.id} value={n.id}>{n.name}</option>)}</datalist>
      <label>{tr("From")}<input list="graph-nodes" disabled={pending} value={from} onChange={e => { setFrom(e.target.value); setResult(undefined); }} /></label>
      <label>{tr("To")}<input list="graph-nodes" disabled={pending} value={to} onChange={e => { setTo(e.target.value); setResult(undefined); }} /></label>
      <button className="primary" disabled={pending || !from.trim() || !to.trim()}>{tr("Find path")}</button>
    </form>
    {failure && <p role="alert">{failure}</p>}
    {result && (result[0] !== revision ? <p>{tr("Index changed. Find the path again.")}</p> :
      !path ? <p>{tr("No path within six steps. Try closer points.")}</p> :
      <ol><li><button onClick={() => pick((path.hops[0]?.from ?? path.from).id)}>{(path.hops[0]?.from ?? path.from).name}</button></li>
        {path.hops.map((hop,i) => <li key={i}>
          {hop.direction === "->" ? "→" : "←"} {hop.edge_kind} · {tr(levels[hop.confidence])} · {hop.evidence_path}:{hop.evidence_line}{" "}
          <button onClick={() => pick(hop.to.id)}>{hop.to.name}</button>
        </li>)}
      </ol>)}
  </>;
}
