/** Shared checks for cloud providers whose models can be selected. */

import type { CloudProviderConfig } from "../types/graph";

export function hasAvailableCloudModels(provider: Pick<CloudProviderConfig, "enabled" | "models">): boolean {
  return provider.enabled && provider.models.length > 0;
}
