export interface SelectableModel {
  provider: string
  id: string
  name?: string
  /** pi 1.9 label shown next to the name (llama.cpp: "preset", "hf cache", …). */
  label?: string
  /** pi 1.9 ordering hint set by the provider; lower sorts first, absent is 0. */
  rank?: number
}

/** pi's rank order (lower first); ties keep the caller's order. */
function byRank(a: SelectableModel, b: SelectableModel): number {
  return (a.rank ?? 0) - (b.rank ?? 0)
}

/** Preserve provider order from the caller and sort each provider's models by
 *  pi's rank (a stable sort, so unranked catalog order is kept), without
 *  mutating the caller's list. */
export function groupModelsByProvider<T extends SelectableModel>(models: readonly T[]) {
  const grouped = new Map<string, T[]>()
  for (const model of models) {
    const list = grouped.get(model.provider) ?? []
    list.push(model)
    grouped.set(model.provider, list)
  }
  return [...grouped.entries()].map(([provider, models]) => ({ provider, models: [...models].sort(byRank) }))
}

/** Plain-text model name for triggers and titles: name (or id) plus the label
 *  when the provider supplies one. Menus style the label themselves. */
export function modelDisplayName(model: SelectableModel): string {
  return `${model.name || model.id}${model.label ? ` · ${model.label}` : ""}`
}
