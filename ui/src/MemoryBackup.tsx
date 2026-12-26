import { useLayoutEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import type { MemoryPreview } from "./types";

export function MemoryBackup({ onRestore, disabled }: { onRestore: () => void; disabled: boolean }) {
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [preview, setPreview] = useState<{ file: string; data: MemoryPreview }>();

  async function choose(exporting: boolean) {
    setMessage("");
    setError("");
    setBusy(true);
    try {
      if (exporting) {
        const folder = await api.backupFolder();
        if (!folder) return;
        const result = await api.exportMemory(folder);
        setMessage(`Verified backup · ${result.count} entries plus conventions · ${result.path}`);
      } else {
        const file = await api.backupFile();
        if (file) setPreview({ file, data: await api.previewMemory(file) });
      }
    } catch (e) { setError(errMsg(e)); }
    finally { setBusy(false); }
  }

  return <>
    <p>Backups include archived entries and conventions. Keep the JSON private and outside the project.</p>
    <button disabled={busy} onClick={() => void choose(true)}>Export memory</button>
    <button disabled={busy || disabled} onClick={() => void choose(false)}>Import memory</button>
    {busy && <p role="status">Preparing backup…</p>}
    {message && <p role="status">{message}</p>}
    {error && <p role="alert" className="setup-error">{error}</p>}
    {preview && <RestoreDialog {...preview} onClose={result => {
      setPreview(undefined);
      if (result) { setMessage(result); onRestore(); }
    }} />}
  </>;
}

function RestoreDialog({ file, data, onClose }: {
  file: string;
  data: MemoryPreview;
  onClose: (result?: string) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [replace, setReplace] = useState<string[]>([]);
  const [exact, setExact] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  useLayoutEffect(() => {
    const node = dialog.current!;
    node.showModal();
    return () => node.close();
  }, []);

  async function apply() {
    setSaving(true);
    setError("");
    try {
      const folder = await api.backupFolder();
      if (!folder) return;
      const result = await api.restoreMemory(file, folder, data.token, replace, exact);
      if (!result.changed) return onClose("No changes.");
      const note = result.indexed ? "Memory index updated." : "Build the project index to enable indexed search.";
      onClose(`Restored · ${result.count} entries. ${note} Safety copy · ${result.safety} ${result.warning ?? ""}`);
    } catch (e) { setError(errMsg(e)); }
    finally { setSaving(false); }
  }

  return <dialog ref={dialog} className="modal-card memory-preview" aria-labelledby="restore-title"
    onCancel={event => { event.preventDefault(); if (!saving) onClose(); }}>
    <div className="modal-head">
      <div>
        <h3 id="restore-title">Review memory backup</h3>
        <span>{new Date(data.created_at * 1000).toLocaleString()} · {data.count} entries · Format 1</span>
        <div>Conventions are compared as one group. Import only trusted backups.</div>
        <code>{file}</code>
      </div>
      <button disabled={saving} onClick={() => onClose()}>Cancel</button>
    </div>
    <div className="modal-body">
      {data.pending && <p role="alert">An earlier restore was interrupted. Review the files and restore again to refresh the index.</p>}
      {data.invalid.length > 0 && <div role="alert" className="setup-error">
        <b>Invalid backup · Import blocked</b>
        {data.invalid.map((issue, i) => <p key={i}>{issue}</p>)}
      </div>}
      {([["New", data.new], ["Matching", data.matching], ["Local only", data.local_only]] as const).map(([title, ids]) =>
        <details key={title}>
          <summary>{title} · {ids.length}</summary>
          {ids.map(id => <code key={id}>{id}</code>)}
        </details>)}
      <h4>Conflicts · {data.conflicts.length}</h4>
      {data.conflicts.map(({ id, current, incoming }) => <section key={id} className="setup-section">
        <b>{id}</b>
        <details><summary>Compare current and incoming</summary>
          <b>Current</b><code>{JSON.stringify(current, null, 2)}</code>
          <b>Incoming</b><code>{JSON.stringify(incoming, null, 2)}</code>
        </details>
        <select aria-label={`Resolve ${id}`} disabled={exact || saving}
          value={exact || replace.includes(id) ? "incoming" : "current"}
          onChange={event => setReplace(event.target.value === "incoming"
            ? [...replace, id] : replace.filter(value => value !== id))}>
          <option value="current">Keep current</option>
          <option value="incoming">Use incoming</option>
        </select>
      </section>)}
      {!!data.local_only.length && <label>
        <input type="checkbox" disabled={saving} checked={exact} onChange={e => setExact(e.target.checked)} />
        Exact recovery · Remove all {data.local_only.length} local-only items and use every incoming version.
      </label>}
    </div>
    <p>Choose a private folder for the safety copy. Restore starts after you select the folder.</p>
    {error && <div className="setup-error" role="alert">{error}</div>}
    <button className="primary" disabled={saving || !!data.invalid.length || (!data.pending && !exact && !data.new.length && !replace.length)}
      onClick={() => void apply()}>
      {saving ? "Preparing restore…" : exact ? "Choose folder and replace all memory" : "Choose folder and restore"}
    </button>
  </dialog>;
}
