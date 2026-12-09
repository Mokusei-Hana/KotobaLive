import type { AppConfig } from "./ipc";

export interface EffectiveTranslationEndpointInfo {
  name: string;
  baseUrl: string;
  apiKey: string;
  isLocal: boolean;
}

export function isLocalLoopbackEndpoint(baseUrl: string): boolean {
  const trimmed = baseUrl.trim().toLowerCase();
  if (!trimmed) return false;
  try {
    const parsed = new URL(trimmed);
    const host = parsed.hostname.toLowerCase();
    return (
      host === "localhost" ||
      host === "127.0.0.1" ||
      host === "::1" ||
      host === "[::1]" ||
      host === "0.0.0.0" ||
      host.endsWith(".local")
    );
  } catch {
    return (
      trimmed.startsWith("http://localhost") ||
      trimmed.startsWith("http://127.0.0.1") ||
      trimmed.startsWith("http://[::1]")
    );
  }
}

/**
 * Resolves the effective real-time translation endpoint taking active scene preset overrides
 * into account (mirrors Rust `resolve_effective_realtime_config`).
 */
export function resolveEffectiveTranslationEndpoint(
  config: AppConfig,
): EffectiveTranslationEndpointInfo {
  const activePreset = config.scene_presets.find(
    (p) => p.id === config.active_scene_preset_id,
  );
  const providerOverrideId = activePreset?.translation_provider_override?.trim();
  const overrideEndpoint = providerOverrideId
    ? config.translation.providers.find((ep) => ep.id === providerOverrideId)
    : undefined;

  if (overrideEndpoint) {
    return {
      name: overrideEndpoint.name || overrideEndpoint.id,
      baseUrl: overrideEndpoint.base_url,
      apiKey: overrideEndpoint.api_key,
      isLocal: isLocalLoopbackEndpoint(overrideEndpoint.base_url),
    };
  }

  return {
    name: config.translation.realtime_model.name || "实时翻译服务",
    baseUrl: config.translation.realtime_model.base_url,
    apiKey: config.translation.realtime_model.api_key,
    isLocal: isLocalLoopbackEndpoint(config.translation.realtime_model.base_url),
  };
}

/**
 * Returns true when translation is currently active, the effective endpoint is a remote cloud API,
 * and no API key has been configured yet.
 */
export function needsTranslationApiKey(config: AppConfig): boolean {
  if (
    !config.translation.enabled ||
    config.overlay.display_mode === "original_only"
  ) {
    return false;
  }
  const endpoint = resolveEffectiveTranslationEndpoint(config);
  if (endpoint.isLocal) {
    return false;
  }
  return endpoint.apiKey.trim().length === 0;
}
