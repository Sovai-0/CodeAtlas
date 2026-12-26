import { tr } from "./i18n";
import { useEffect, useState } from "react";
import { api, errMsg } from "./api";
import type { Integration, ChangePreview } from "./types";

export type Task = Integration & { label: string };
export type Reviewed = Task & { preview: ChangePreview; selected: boolean };

export async function applyChange(task: Reviewed) {
  const { preview, selected, label, ...request } = task;
  const result = await api.integration(request, preview.token);
  if (!result.updated) throw new Error(result.diff || tr("Settings changed. Preview again."));
  return label + tr(request.remove ? " removed" : " configured");
}

export function IntegrationReview({ tasks, onCancel, onApply }: {
  tasks: Task[]; onCancel: () => void; onApply: (targets: Reviewed[]) => void;
}) {
  const [rows, setRows] = useState<Reviewed[]>();
  useEffect(() => {
    let live = true;
    Promise.all(tasks.map(async task => {
      try {
        const {kind,target,remove,project} = task;
        const preview = await api.integration({kind,target,remove,project});
        return { ...task, preview, selected: ["add", "remove"].includes(preview.action) };
      } catch (e) {
        return { ...task, selected: false, preview: {
          action: "review" as const, diff: errMsg(e), token: "", path: "", updated: false,
        } };
      }
    })).then(results => { if (live) setRows(results); });
    return () => { live = false; };
  }, [tasks]);
  const chosen = rows?.filter(row => row.selected) ?? [];
  return <section className="integration-review">
    <div className="row">
      <b>{tr("Review changes")}</b>
      <button onClick={onCancel}>{tr("Cancel")}</button>
      <button className="primary" disabled={!chosen.length} onClick={() => onApply(chosen)}>{tr("Apply selected (")}{chosen.length})</button>
    </div>
    {!rows && <p role="status">{tr("Preparing preview…")}</p>}
    {rows?.map((row) => <div key={row.kind + row.target}>
      <label><input type="checkbox" checked={row.selected}
        disabled={!["add", "remove"].includes(row.preview.action)}
        onChange={() => setRows(rows.map(r => r === row ? { ...r, selected: !r.selected } : r))} />
        {row.label} · {tr(row.preview.action)}</label>
      <div>{row.preview.path}</div>
      <pre>{row.preview.diff || tr("No change needed.")}</pre>
    </div>)}
  </section>;
}
