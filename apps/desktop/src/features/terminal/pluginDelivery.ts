export type InsertResult = "delivered" | "target_closed" | "failed";
export type DeliveryStatus = InsertResult | "denied" | "empty" | "too_large";

export async function deliverPluginText(
  text: unknown,
  permitted: boolean,
  insert: (value: string) => Promise<InsertResult>,
): Promise<DeliveryStatus> {
  if (!permitted) return "denied";
  if (typeof text !== "string" || !text.trim()) return "empty";
  if (text.length > 4096) return "too_large";
  try {
    return await insert(text);
  } catch {
    return "failed";
  }
}
