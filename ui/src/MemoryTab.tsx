import { tr, locale } from "./i18n";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import type { MemoryChange, MemoryDraft, MemoryLocation, MemoryRow, MemoryView } from "./types";

const kinds: Record<string,string> = {
  decision: "Decision", solved_bug: "Solved bug", known_issue: "Known issue", convention: "Convention",
};
const date = (s?: number) => s ? new Date(s * 1000).toLocaleString(locale) : tr("Unknown");
const author = (r: MemoryRow) => r.agent?.trim() || tr("Unknown");
const lines = (s: string) => s.split("\n").map(v => v.trim()).filter(Boolean);

function Version({ row }: { row: MemoryRow }) {
  return <section>
    <b>{row.title} · {tr(row.status)}</b>
    <p>{row.summary}</p><p>{row.details}</p>
    <p>{row.tags.join(" · ")}</p>
    {row.anchors.map((a,i) => <p key={i}>{a.target}</p>)}
    <small>{author(row)} · {date(row.updated)}</small>
  </section>;
}

type Action = MemoryChange["action"];
type Selection = { row?: MemoryRow; token: string; action: Action };

function Editor({ selected, submit, close }: {
  selected: Selection;
  submit: (token: string, change: MemoryChange) => Promise<MemoryView>;
  close: () => void;
}) {
  const {row, action} = selected;
  const ref = useRef<HTMLDialogElement>(null);
  const [busy,setBusy] = useState(false);
  const [error,setError] = useState("");
  const [conflict,setConflict] = useState<MemoryView>();
  const [kind,setKind] = useState(row?.kind ?? "decision");
  const current = conflict?.rows.find(r => r.key === row?.key);
  const editing = action === "create" || action === "edit";
  const deleting = action === "delete";
  const title = {create:tr("New memory"),edit:tr("Edit memory"),archive:tr("Archive entry"),restore:tr("Restore entry"),delete:tr("Delete permanently")}[action];
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  async function save(form: HTMLFormElement) {
    const fields = new FormData(form);
    const value = (name: string) => String(fields.get(name) ?? "");
    const draft: MemoryDraft = {
      kind, title:value("title"), summary:value("summary"), details:value("details"),
      tags:lines(value("tags")), anchors:lines(value("anchors")), refresh:fields.has("refresh"),
    };
    setBusy(true);
    setError("");
    try {
      const result = await submit(conflict?.token ?? selected.token, editing
        ? {action, key:row?.key, draft}
        : {action, key:row!.key, confirmed:deleting});
      if (!result.conflict) return close();
      setConflict(result);
      ref.current?.querySelector(".modal-body")?.scrollTo(0,0);
    } catch(e) { setError(errMsg(e)); }
    finally { setBusy(false); }
  }
  return <dialog className="modal-card memory-form" ref={ref} aria-labelledby="memory-title"
    onCancel={e => {e.preventDefault(); if (!busy) close();}}>
    <h3 id="memory-title">{title}</h3>
    <form className="modal-body" id="memory-edit" onSubmit={e => {e.preventDefault(); void save(e.currentTarget);}}>
      {conflict && <div role="alert">
        <p className="memory-review">{tr("Project memory changed. Nothing was overwritten. Review before continuing.")}</p>
        {row && <><h4>{tr("Current version")}</h4>{current ? <Version row={current}/> :
          <p>{tr("Entry removed or moved. Close to see the refreshed list.")}</p>}</>}
        <h4>{editing ? tr("Your draft") : tr("Original version")}</h4>
      </div>}
      {editing ? <>
        <label>{tr("Type")}<select disabled={!!row || busy} value={kind} onChange={e => setKind(e.target.value)}>
          {Object.entries(kinds).map(([k,v]) => <option key={k} value={k}>{tr(v)}</option>)}
        </select></label>
        <label style={kind==="convention" ? {display:"none"} : undefined}>
          {tr("Title")}<input name="title" required={kind!=="convention"} defaultValue={row?.title} readOnly={busy}/></label>
        <label>{kind==="convention" ? tr("Rule") : tr("Summary")}<textarea name="summary" required rows={3} defaultValue={row?.summary} readOnly={busy}/></label>
        <div hidden={kind==="convention"}>
          <label>{tr("Details")}<textarea name="details" rows={3} defaultValue={row?.details} readOnly={busy}/></label>
          <label>{tr("Tags · one per line")}<textarea name="tags" rows={2} defaultValue={row?.tags.join("\n")} readOnly={busy}/></label>
          <label>{tr("Anchors · one symbol, node ID or file per line")}<textarea name="anchors" rows={3}
            defaultValue={row?.anchors.map(a => a.target).join("\n")} readOnly={busy}/></label>
          {row && <label style={{display:"block"}}><input type="checkbox" name="refresh" disabled={busy}/> {tr("Accept current indexed versions of all anchors")}</label>}
        </div>
      </> : row && <Version row={row}/>}
      {deleting && <p className="memory-review">{tr("This removes the archived record from project memory. Only a prior backup can recover it.")}</p>}
    </form>
    {error && <p role="alert" className="setup-error">{error}</p>}
    <footer className="memory-actions">
      <button disabled={busy} onClick={close}>{tr("Cancel")}</button>
      <button className={deleting ? "danger" : "primary"} form="memory-edit"
        disabled={busy || (!!conflict && !!row && (!current || !editing))}>
        {busy ? tr("Saving…") : editing ? conflict ? tr("Save reviewed draft") : tr("Save") : title}
      </button>
    </footer>
  </dialog>;
}

export function MemoryTab({project,revision,restored,onSource}:{
  project:string; revision?:number; restored:number; onSource:(location:MemoryLocation)=>void;
}) {
  const [view,setView] = useState<MemoryView>();
  const [selection,select] = useState<Selection>();
  const [query,setQuery] = useState("");
  const [kind,setKind] = useState("");
  const [status,setStatus] = useState("active");
  const [agent,setAgent] = useState("");
  const [stale,setStale] = useState(false);
  const [error,setError] = useState("");
  const [refresh,reload] = useState(0);
  const request = useRef(0);
  useEffect(() => {
    const id = ++request.current;
    setError("");
    api.projectMemory(project).then(v => { if (request.current === id) setView(v); })
      .catch(e => { if (request.current === id) { setView(undefined); setError(errMsg(e)); } });
    return () => { request.current++; };
  }, [project,revision,restored,refresh]);
  const rows = view?.rows ?? [];
  const visible = rows.filter(r => (!kind || r.kind===kind) && (!status || r.status===status)
    && (!agent || author(r)===agent) && (!stale || r.stale.length)
    && [r.title,r.summary,r.details,...r.tags,...r.anchors.flatMap(a=>[a.target,a.location?.name,a.location?.path])]
      .join(" ").toLowerCase().includes(query.trim().toLowerCase()));
  const open = (action:Action,row?:MemoryRow) => select({action,row,token:view!.token});
  const review = new Set<string>();
  const decisions = new Map<string,MemoryRow>();
  for (const r of rows) {
    if (r.kind!=="decision" || r.status!=="active") continue;
    for (const {target} of r.anchors) {
      const other=decisions.get(target);
      if (other && (other.title!==r.title || other.summary!==r.summary || other.details!==r.details)) {
        review.add(other.key); review.add(r.key);
      }
      if (!other) decisions.set(target,r);
    }
  }
  return <>
    <div className="toolbar memory-tools">
      <input className="grow" type="search" aria-label={tr("Search memory")} placeholder={tr("Search notes, tags or anchors")} value={query} onChange={e=>setQuery(e.target.value)}/>
      <button onClick={()=>reload(n=>n+1)}>{tr("Refresh")}</button>
      <button className="primary" disabled={!view || !!error} onClick={()=>open("create")}>{tr("New memory")}</button>
      <select aria-label={tr("Type")} value={kind} onChange={e=>setKind(e.target.value)}>
        <option value="">{tr("All types")}</option>{Object.entries(kinds).map(([k,v])=><option key={k} value={k}>{tr(v)}</option>)}
      </select>
      <select aria-label={tr("Author")} value={agent} onChange={e=>setAgent(e.target.value)}>
        <option value="">{tr("All authors")}</option>{Array.from(new Set(rows.map(author))).map(a=><option key={a}>{a}</option>)}
      </select>
      <select aria-label={tr("Status")} value={status} onChange={e=>setStatus(e.target.value)}>
        <option value="active">{tr("Active")}</option><option value="archived">{tr("Archive")}</option><option value="">{tr("All statuses")}</option>
      </select>
      <label><input type="checkbox" checked={stale} onChange={e=>setStale(e.target.checked)}/>{tr("Stale anchors")}</label>
    </div>
    <div className="scroll pad memory-list">
      {error ? <p className="setup-error" role="alert">{error}</p> : !view ? <p>{tr("Loading…")}</p> : <>
        {!view.indexed && <p>{tr("Index the project to verify anchors and open source.")}</p>}
        <p className="muted">{visible.length} {tr("of")} {rows.length} {tr("records · Export or import under Project memory in the sidebar.")}</p>
        {visible.map(r=><article key={r.key}>
          <div className="memory-kind">{tr(kinds[r.kind])} · {tr(r.status)}</div>
          {r.kind!=="convention" && <h3>{r.title}</h3>}
          <p>{r.summary}</p>
          {r.details && <details><summary>{tr("Details")}</summary><p>{r.details}</p></details>}
          <p className="muted">{tr("Source ·")} {author(r)} {tr("· Created")} {date(r.created)} {tr("· Updated")} {date(r.updated)}</p>
          {r.tags.length>0 && <p>{r.tags.map(t=>"#"+t).join("  ")}</p>}
          {review.has(r.key) && <p className="memory-review">{tr("Review needed · Different decisions share an anchor.")}</p>}
          {r.stale.map(reason=><p className="memory-review" key={reason}>{reason.replace("signature_changed:",tr("Signature changed · ")).replace("modified:",tr("Code changed · ")).replace("missing:",tr("Missing · "))}</p>)}
          <div className="memory-actions">{r.anchors.map(({target,location:l},i)=>l ?
            <button key={i} title={target} onClick={()=>onSource(l)}>{l.name} · {l.path}:{l.start_line}</button> : <code key={i}>{target}</code>)}</div>
          <div className="memory-actions">
            <button onClick={()=>open("edit",r)}>{tr("Edit")}</button>
            {r.status==="active" ? <button onClick={()=>open("archive",r)}>{tr("Archive")}</button> :
            <><button onClick={()=>open("restore",r)}>{tr("Restore")}</button><button onClick={()=>open("delete",r)}>{tr("Delete…")}</button></>}
          </div>
        </article>)}
        {!visible.length && <p>{rows.length ? tr("No matching records.") : tr("No project memory yet.")}</p>}
        {!agent && !stale && status!=="archived" && (!kind || kind==="convention") &&
          [...view.boundaries,...Object.entries(view.patterns).map(([k,v])=>k+" · "+v)]
            .filter(v=>v.toLowerCase().includes(query.toLowerCase())).map((v,i)=><article key={i}>{tr("Project convention · read only")}<p>{v}</p></article>)}
      </>}
    </div>
    {selection && <Editor selected={selection} close={()=>select(undefined)} submit={async (token,change)=>{
      const result=await api.projectMemory(project,[token,change]);
      request.current++;
      setView(result);
      setError("");
      return result;
    }}/>}
  </>;
}
