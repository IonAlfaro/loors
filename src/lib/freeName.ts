/** `wanted`, or the first of `wanted-2`, `wanted-3`... that is not in `taken` (case does not count: Windows file names). */
export function freeName(wanted: string, taken: string[]): string {
  const used = new Set(taken.map((name) => name.toLowerCase()));
  let name = wanted;
  for (let n = 2; used.has(name.toLowerCase()); n += 1) name = `${wanted}-${n}`;
  return name;
}
