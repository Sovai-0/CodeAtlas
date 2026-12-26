import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import type { CleanupPreview, CleanupResult } from "./types";

export function CleanupDialog({project, close}: {project:string; close:(result?:CleanupResult)=>void}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const running = useRef(false);
  const [full, setFull] = useState(false);
  const [preview, setPreview] = useState<CleanupPreview>();
  const [retry, setRetry] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [forget, setForget] = useState(false);
  const [confirmation, setConfirmation] = useState("");
  const [folder, setFolder] = useState<string|null>(null);
  useLayoutEffect(() => {
    const node = dialog.current!;
    node.showModal();
    return () => node.close();
  }, []);
  useEffect(() => {
    let active = true;
    api.previewCleanup(project, full).then(p => {
      if (!active) return;
      if (full && !p.counts) throw new Error("Missing memory counts");
      setPreview(p);
    }).catch(e => { if (active) setError("Could not verify contents. "+errMsg(e)); });
    return () => { active = false; };
  }, [project,full,retry]);
  function review(mode:boolean) {
    setPreview(undefined); setConfirmation(""); setError(""); setForget(false); setFolder(null);
    setFull(mode); setRetry(n=>n+1);
  }
  const ready = !!preview?.files.length && (!full || (!!preview.counts && !!folder && confirmation==="DELETE"));
  async function run(pick:boolean) {
    if (running.current || !preview || (!pick && !ready)) return;
    running.current = true;
    setBusy(true);
    try {
      if (pick) {
        const selected = await api.backupFolder();
        if (selected) setFolder(selected);
      } else {
        close(await api.applyCleanup({project,full,token:preview.token,folder,confirmation,forget}));
      }
    } catch(e) {
      setError(errMsg(e)); setPreview(undefined); setConfirmation("");
    } finally { running.current = false; setBusy(false); }
  }
  const counts = preview?.counts;
  return <dialog ref={dialog} className="modal-card cleanup" aria-labelledby="cleanup-title"
    onCancel={e=>{e.preventDefault(); if (!running.current) close();}}>
    <div className="modal-head"><h3 id="cleanup-title">Manage project data</h3></div>
    <div className="modal-body">
      <div className="cleanup-modes">
        <button disabled={busy} aria-pressed={!full} onClick={()=>review(false)}>Clear index only</button>
        <button disabled={busy} aria-pressed={full} onClick={()=>review(true)}>Delete project data</button>
      </div>
      <code>{preview?.path ?? project}</code>
      <p>{full ? "Permanently remove the listed CodeAtlas files, including memory, settings and history."
        : "Remove the SQLite index and its journals. Keep memory, settings, reports and history."}
        {" "}Watching stops until reindexing. Source files, Git rules, lock files and unlisted files stay in place.</p>
      {error ? <div className="setup-error" role="alert">{error}
        <p><button disabled={busy} onClick={()=>review(full)}>Review again</button></p></div> :
        !preview ? <p role="status">Checking contents…</p> : <>
          {counts && <div className="cleanup-counts">
            <span>Decisions <b>{counts.decisions}</b></span><span>Solved bugs <b>{counts.solved}</b></span>
            <span>Known issues <b>{counts.issues}</b></span><span>Conventions <b>{counts.conventions}</b></span>
            <span>Archived <b>{counts.archived}</b></span>
          </div>}
          {preview.files.length===0 ? <p>Nothing to remove.</p> : <>
            <details><summary>Files to remove ({preview.files.length})</summary>
              {preview.files.map(name=><code key={name}>{name}</code>)}</details>
            {full && <>
              <p>Choose a private folder outside the project. A verified, unencrypted backup of memory and conventions is required. Settings, reports and history are excluded.</p>
              <button disabled={busy} onClick={()=>void run(true)}>Choose backup folder…</button>
              {folder && <code>{folder}</code>}
              <label>Type DELETE to confirm <input disabled={busy} autoComplete="off" value={confirmation}
                onChange={e=>setConfirmation(e.target.value)}/></label>
            </>}
            <label><input type="checkbox" checked={forget} disabled={busy} onChange={e=>setForget(e.target.checked)}/> Also remove from list after cleanup</label>
          </>}
        </>}
    </div>
    <footer><button disabled={busy} onClick={()=>close()}>Cancel</button>
      <button className={full?"danger":"primary"} disabled={busy || !ready} onClick={()=>void run(false)}>
        {busy ? "Working…" : full ? "Back up and delete" : "Clear index"}</button></footer>
  </dialog>;
}
