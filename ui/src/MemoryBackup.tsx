import { tr, locale } from "./i18n";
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
        setMessage(`${tr("Verified backup")} · ${result.count} ${tr("entries plus conventions")} · ${result.path}`);
      } else {
        const file = await api.backupFile();
        if (file) setPreview({ file, data: await api.previewMemory(file) });
      }
    } catch (e) { setError(errMsg(e)); }
    finally { setBusy(false); }
  }

  return <>
    <p>{tr("Backups include archived entries and conventions. Keep the JSON private and outside the project.")}</p>
    <button disabled={busy} onClick={() => void choose(true)}>{tr("Export memory")}</button>
    <button disabled={busy || disabled} onClick={() => void choose(false)}>{tr("Import memory")}</button>
    {busy && <p role="status">{tr("Preparing backup…")}</p>}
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
      if (!result.changed) return onClose(tr("No changes."));
      const note = result.indexed ? tr("Memory index updated.") : tr("Build the project index to enable indexed search.");
      onClose(`${tr("Restored")} · ${result.count} ${tr("entries")}. ${note} ${tr("Safety copy")} · ${result.safety} ${result.warning ?? ""}`);
    } catch (e) { setError(errMsg(e)); }
    finally { setSaving(false); }
  }

  return <dialog ref={dialog} className="modal-card memory-preview" aria-labelledby="restore-title"
    onCancel={event => { event.preventDefault(); if (!saving) onClose(); }}>
    <div className="modal-head">
      <div>
        <h3 id="restore-title">{tr("Review memory backup")}</h3>
        <span>{new Date(data.created_at * 1000).toLocaleString(locale)} · {data.count} {tr("entries · Format 1")}</span>
        <div>{tr("Conventions are compared as one group. Import only trusted backups.")}</div>
        <code>{file}</code>
      </div>
      <button disabled={saving} onClick={() => onClose()}>{tr("Cancel")}</button>
    </div>
    <div className="modal-body">
      {data.pending && <p role="alert">{tr("An earlier restore was interrupted. Review the files and restore again to refresh the index.")}</p>}
      {data.invalid.length > 0 && <div role="alert" className="setup-error">
        <b>{tr("Invalid backup · Import blocked")}</b>
        {data.invalid.map((issue, i) => <p key={i}>{issue}</p>)}
      </div>}
      {([[tr("New"), data.new], [tr("Matching"), data.matching], [tr("Local only"), data.local_only]] as const).map(([title, ids]) =>
        <details key={title}>
          <summary>{title} · {ids.length}</summary>
          {ids.map(id => <code key={id}>{id}</code>)}
        </details>)}
      <h4>{tr("Conflicts ·")} {data.conflicts.length}</h4>
      {data.conflicts.map(({ id, current, incoming }) => <section key={id} className="setup-section">
        <b>{id}</b>
        <details><summary>{tr("Compare current and incoming")}</summary>
          <b>{tr("Current")}</b><code>{JSON.stringify(current, null, 2)}</code>
          <b>{tr("Incoming")}</b><code>{JSON.stringify(incoming, null, 2)}</code>
        </details>
        <select aria-label={`${tr("Resolve")} ${id}`} disabled={exact || saving}
          value={exact || replace.includes(id) ? "incoming" : "current"}
          onChange={event => setReplace(event.target.value === "incoming"
            ? [...replace, id] : replace.filter(value => value !== id))}>
          <option value="current">{tr("Keep current")}</option>
          <option value="incoming">{tr("Use incoming")}</option>
        </select>
      </section>)}
      {!!data.local_only.length && <label>
        <input type="checkbox" disabled={saving} checked={exact} onChange={e => setExact(e.target.checked)} />
        {tr("Exact recovery · Remove all")} {data.local_only.length} {tr("local-only items and use every incoming version.")}
      </label>}
    </div>
    <p>{tr("Choose a private folder for the safety copy. Restore starts after you select the folder.")}</p>
    {error && <div className="setup-error" role="alert">{error}</div>}
    <button className="primary" disabled={saving || !!data.invalid.length || (!data.pending && !exact && !data.new.length && !replace.length)}
      onClick={() => void apply()}>
      {saving ? tr("Preparing restore…") : exact ? tr("Choose folder and replace all memory") : tr("Choose folder and restore")}
    </button>
  </dialog>;
}
