import { useEffect, useRef } from "react";
import cytoscape, { type Core, type EdgeSingular } from "cytoscape";
import type { Confidence, GraphData, GraphEdge, GraphNode } from "./types";

const KIND_COLORS: Record<string, string> = {
  file: "#6b7bd6", module: "#9b6bd6", function: "#2fa37a", method: "#2fa37a",
  class: "#d68a2f", struct: "#d68a2f", interface: "#d6602f", test: "#c94f8a",
};
const colorFor = (k: string) => KIND_COLORS[k] ?? "#7a8699";

interface Props {
  selected?: string;
  data: GraphData | null;
  dark: boolean;
  onSelect: (n: GraphNode) => void;
  onExpand: (n: GraphNode) => void;
  onEdge: (e: GraphEdge) => void;
}

export default function GraphView({ data, selected, dark, onSelect, onExpand, onEdge }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const cbs = useRef({ onSelect, onExpand, onEdge });
  cbs.current = { onSelect, onExpand, onEdge };
  const nodes = useRef(new Map<string, GraphNode>());

  useEffect(() => {
    if (!host.current) return;
    const c = cytoscape({ container: host.current, wheelSensitivity: 0.3, minZoom: 0.05, maxZoom: 3 });
    c.on("tap", "node", (e) => { const n = nodes.current.get(e.target.id()); if (n) cbs.current.onSelect(n); });
    c.on("dbltap", "node", (e) => { const n = nodes.current.get(e.target.id()); if (n) cbs.current.onExpand(n); });
    c.on("tap", "edge", (e) => { cbs.current.onEdge(e.target.data("edge")); });
    c.on("select", "node", (e) => {
      c.elements().addClass("dimmed");
      e.target.closedNeighborhood().removeClass("dimmed");
    });
    c.on("unselect", "node", () => c.elements().removeClass("dimmed"));
    let resizeFrame = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(resizeFrame);
      resizeFrame = requestAnimationFrame(() => {
        c.resize();
      });
    });
    observer.observe(host.current);
    cy.current = c;
    return () => {
      cancelAnimationFrame(resizeFrame);
      observer.disconnect();
      c.destroy();
      cy.current = null;
    };
  }, []);

  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    const text = dark ? "#e6e9ef" : "#1d2430";
    const edge = dark ? "#4a5568" : "#b4bdcb";
    c.style([
      { selector: "node", style: {
        "background-color": "data(color)", label: "data(label)", color: text, "font-size": 10,
        "text-valign": "bottom", "text-margin-y": 4, "text-outline-width": 2,
        "text-outline-color": dark ? "#12151c" : "#ffffff", width: 22, height: 22,
        "border-width": 1, "border-color": dark ? "#12151c" : "#fff" } },
      { selector: "node:selected", style: { "border-width": 3, "border-color": "#ffb020" } },
      { selector: "edge", style: {
        width: (element: EdgeSingular) => element.data("w"), "line-color": edge, "target-arrow-color": edge, "target-arrow-shape": "triangle",
        "curve-style": "bezier", opacity: (element: EdgeSingular) => element.data("op") } },
      { selector: "edge[low]", style: { "line-style": "dashed" } },
      { selector: "edge:selected", style: { "line-color": "#4ea0d7", "target-arrow-color": "#4ea0d7", width: 3 } },
      { selector: ".dimmed", style: { opacity: 0.27 } },
      { selector: ":parent", style: { "background-opacity": 0.1, "border-width": 1, "border-color": edge } },
    ]);
  }, [dark, data]);

  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    if (!data) { c.elements().remove(); return; }
    nodes.current = new Map(data.nodes.map((n) => [n.id, n]));
    const ids = new Set(data.nodes.map((n) => n.id));
    const confidence: Record<Confidence, number> = { explicit: 1, resolved: 0.7, inferred: 0.35 };
    const groups = Array.from(new Set(data.nodes.flatMap((node) => {
      const group = node.metadata?.group;
      return typeof group === "string" ? [group] : [];
    })));
    c.batch(() => {
      c.elements().remove();
      c.add(groups.map((label) => ({ data: { id: "group:" + label, label, color: "#758294" } })));
      c.add(data.nodes.map((n) => ({ data: {
        id: n.id, label: n.name, color: colorFor(n.kind),
        parent: typeof n.metadata?.group === "string" ? "group:" + n.metadata.group : undefined,
      } })));
      c.add(data.edges.filter((e) => ids.has(e.source) && ids.has(e.target)).map((e, i) => {
        const k = confidence[e.confidence];
        return { data: { id: "edge:" + i, edge: e, source: e.source, target: e.target, w: 1 + k, op: 0.4 + k * 0.5, ...(k < 0.5 ? { low: 1 } : {}) } };
      }));
    });
    c.layout({ name: "cose", animate: false, nodeRepulsion: () => 9000, idealEdgeLength: () => 70, fit: true, padding: 30 }).run();
  }, [data]);

  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.nodes(":selected").unselect();
    if (selected) c.getElementById(selected).select();
  }, [data, selected]);

  return <div className="graph" ref={host} />;
}
