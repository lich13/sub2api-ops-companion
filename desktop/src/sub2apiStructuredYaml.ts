import { parseDocument, stringify } from "yaml";

export const structuredText = (value: unknown) =>
  typeof value === "string" ? value : value == null ? "" : stringify(value);

export function structuredValue(text: string, type: string) {
  const document = parseDocument(text, { uniqueKeys: true });
  if (document.errors.length)
    return { value: text, error: "YAML 语法无效，请检查缩进和重复字段" };
  let value: unknown;
  try {
    value = document.toJS({ maxAliasCount: 100 });
  } catch {
    return { value: text, error: "YAML 别名数量过多" };
  }
  const valid =
    type === "array"
      ? Array.isArray(value)
      : !!value && typeof value === "object" && !Array.isArray(value);
  return {
    value: valid ? value : text,
    error: valid ? "" : type === "array" ? "需要 YAML 列表" : "需要 YAML 映射",
  };
}
