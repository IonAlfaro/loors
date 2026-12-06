export interface DispatcherRouteSpec {
  id: string;
  label: string;
  description: string;
}

export const DEFAULT_DISPATCHER_ROUTES: DispatcherRouteSpec[] = [
  { id: "route_a", label: "Ruta A", description: "Primera categoría o departamento" },
  { id: "route_b", label: "Ruta B", description: "Segunda categoría o departamento" },
  { id: "route_c", label: "Ruta C", description: "Tercera categoría o departamento" },
];

export function sanitizeRouteId(raw: string, fallback: string): string {
  const cleaned = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "_")
    .replace(/^_+|_+$/g, "");
  return !cleaned || cleaned === "fallback" || cleaned.endsWith("_ref") ? fallback : cleaned;
}

export function getDispatcherRoutes(config: Record<string, unknown>): DispatcherRouteSpec[] {
  const raw = config.routes;
  if (!Array.isArray(raw) || raw.length === 0) {
    return DEFAULT_DISPATCHER_ROUTES;
  }
  const seen = new Set<string>();
  const out: DispatcherRouteSpec[] = [];
  raw.forEach((item, index) => {
    if (!item || typeof item !== "object") return;
    const obj = item as Record<string, unknown>;
    const id = sanitizeRouteId(String(obj.id ?? ""), `route_${index + 1}`);
    if (seen.has(id)) return;
    seen.add(id);
    const label = String(obj.label ?? "").trim() || id;
    const description = String(obj.description ?? "").trim();
    out.push({ id, label, description });
  });
  return out.length > 0 ? out : DEFAULT_DISPATCHER_ROUTES;
}
