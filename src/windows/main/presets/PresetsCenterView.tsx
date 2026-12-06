import { useCallback, useState } from "react";
import { BookMarked, Sparkles } from "lucide-react";
import { SegmentedTabs } from "@/design-system";
import type {
  AppConfig,
  GlossaryEntry,
  GlossaryProfile,
  ScenePreset,
} from "@/lib/ipc";
import { GlossaryView } from "./GlossaryView";
import { ScenePresetsView } from "./ScenePresetsView";

export type PresetsSubTab = "scene_presets" | "glossary";

export interface PresetsCenterViewProps {
  config: AppConfig;
  profiles: GlossaryProfile[];
  selectedProfileId: string | null;
  entries: GlossaryEntry[];
  onSaveConfig: (next: AppConfig) => Promise<void>;
  onApplyPreset: (preset: ScenePreset, configBase?: AppConfig) => Promise<void>;
  onSelectProfile: (profileId: string | null) => Promise<void>;
  onRefreshProfiles: (preferredProfileId?: string | null) => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
}

export function PresetsCenterView({
  config,
  profiles,
  selectedProfileId,
  entries,
  onSaveConfig,
  onApplyPreset,
  onSelectProfile,
  onRefreshProfiles,
  onNotice,
}: PresetsCenterViewProps) {
  const [subTab, setSubTab] = useState<PresetsSubTab>("scene_presets");

  const handleOpenGlossaryProfile = useCallback(
    (profileId: string | null) => {
      if (profileId) {
        void onSelectProfile(profileId);
      }
      setSubTab("glossary");
    },
    [onSelectProfile],
  );

  const handleClearPresetGlossaryRef = useCallback(
    async (profileId: string) => {
      const hasRef = config.scene_presets.some(
        (p) => p.glossary_profile_id === profileId,
      );
      if (!hasRef) return;
      const nextPresets = config.scene_presets.map((p) =>
        p.glossary_profile_id === profileId
          ? { ...p, glossary_profile_id: null }
          : p,
      );
      await onSaveConfig({ ...config, scene_presets: nextPresets });
    },
    [config, onSaveConfig],
  );

  return (
    <section className="mx-auto flex min-h-0 w-full max-w-5xl flex-1 flex-col gap-3.5 overflow-hidden px-5 py-4">
      {/* Top Soft Segmented Sub-View Switch */}
      <div className="flex flex-wrap items-center justify-between gap-2 shrink-0">
        <SegmentedTabs<PresetsSubTab>
          aria-label="预设与术语子视图"
          variant="pill"
          value={subTab}
          onChange={setSubTab}
          items={[
            {
              value: "scene_presets",
              label: "场景预设",
              icon: <Sparkles className="h-3.5 w-3.5" strokeWidth={1.5} />,
              badge: config.scene_presets.length,
            },
            {
              value: "glossary",
              label: "自定义术语库",
              icon: <BookMarked className="h-3.5 w-3.5" strokeWidth={1.5} />,
              badge: profiles.length,
            },
          ]}
        />

        <p className="text-xs text-[var(--text-muted)]">
          {subTab === "scene_presets"
            ? "全局默认 + 场景按需覆写 · 一键联动音源、字幕外观与术语库"
            : "按偶像团体 / 主播 / 作品管理专有名词 · 自动联动识别与翻译"}
        </p>
      </div>

      {subTab === "scene_presets" ? (
        <ScenePresetsView
          config={config}
          glossaryProfiles={profiles}
          onSaveConfig={onSaveConfig}
          onApplyPreset={onApplyPreset}
          onOpenGlossaryProfile={handleOpenGlossaryProfile}
          onNotice={onNotice}
        />
      ) : (
        <GlossaryView
          config={config}
          profiles={profiles}
          selectedProfileId={selectedProfileId}
          entries={entries}
          onSelectProfile={onSelectProfile}
          onRefreshProfiles={onRefreshProfiles}
          onClearPresetGlossaryRef={handleClearPresetGlossaryRef}
          onNotice={onNotice}
        />
      )}
    </section>
  );
}
