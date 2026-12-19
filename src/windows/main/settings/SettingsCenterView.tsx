import { useEffect, useState } from "react";
import {
  AudioLines,
  BookOpen,
  Keyboard,
  Languages,
  Palette,
} from "lucide-react";
import {
  ScrollArea,
  SegmentedTabs,
  type SegmentedTabItem,
} from "@/design-system";
import { AppearanceSection } from "./AppearanceSection";
import { AsrSection } from "./AsrSection";
import { DictionariesSection } from "./DictionariesSection";
import { SystemSection } from "./SystemSection";
import { TranslationSection } from "./TranslationSection";
import type { SettingsCenterViewProps, SettingsSectionId } from "./types";

const SECTION_ITEMS: readonly SegmentedTabItem<SettingsSectionId>[] = [
  {
    value: "appearance",
    label: "外观与悬浮窗",
    icon: <Palette className="h-3.5 w-3.5 text-pink-500 dark:text-pink-400" strokeWidth={1.7} />,
  },
  {
    value: "asr",
    label: "语音识别",
    icon: <AudioLines className="h-3.5 w-3.5 text-sky-500 dark:text-sky-400" strokeWidth={1.7} />,
  },
  {
    value: "translation",
    label: "翻译与 AI 解析",
    icon: <Languages className="h-3.5 w-3.5 text-violet-500 dark:text-violet-400" strokeWidth={1.7} />,
  },
  {
    value: "dictionaries",
    label: "离线词典",
    icon: <BookOpen className="h-3.5 w-3.5 text-emerald-500 dark:text-emerald-400" strokeWidth={1.7} />,
  },
  {
    value: "system",
    label: "系统与更新",
    icon: <Keyboard className="h-3.5 w-3.5 text-amber-500 dark:text-amber-400" strokeWidth={1.7} />,
  },
];

const SECTION_HINTS: Record<SettingsSectionId, string> = {
  appearance: "主题明暗、8 组日系推色与悬浮字幕实时可视化预览",
  asr: "本地多后端 Whisper 模型库与云端流式识别配置",
  translation: "全局共享服务商端点池、双角色模型与高级 Prompt 模板",
  dictionaries: "内置词典与 Yomitan 离线词典导入及查询排序",
  system: "软件内更新、全局快捷键录制、临时音频配额与首次引导",
};

export function SettingsCenterView({
  config,
  resolvedThemeMode,
  appDataDir,
  isPortable,
  isCaptureRunning = false,
  initialSection = "appearance",
  onPatchConfig,
  onSetTheme,
  onPatchOverlay,
  onUpsertTranslationProvider,
  onDeleteTranslationProvider,
  onUpdateShortcuts,
  onReopenOnboarding,
  onNotice,
  onPickOpenFile,
  onOpenDataDir,
  onTestProviderEndpoint,
}: SettingsCenterViewProps) {
  const [section, setSection] = useState<SettingsSectionId>(initialSection);

  useEffect(() => {
    setSection(initialSection);
  }, [initialSection]);

  return (
    <section className="mx-auto flex min-h-0 w-full max-w-5xl flex-1 flex-col gap-3.5 overflow-hidden px-5 py-4">
      {/* Clean Top SegmentedTabs — No Admin Dashboard Sidebar */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2">
        <SegmentedTabs<SettingsSectionId>
          aria-label="设置与资源中心分节"
          variant="pill"
          value={section}
          onChange={setSection}
          items={SECTION_ITEMS}
        />
        <p className="hidden text-xs text-[var(--text-muted)] xl:block">
          {SECTION_HINTS[section]}
        </p>
      </div>

      {/* Scrollable Airy Section Viewport — keep sections mounted to preserve unsaved drafts across tab switches */}
      <ScrollArea className="min-h-0 flex-1 pr-1">
        <div className="mx-auto flex w-full max-w-4xl flex-col pb-6">
          <div className={section === "appearance" ? "flex flex-col" : "hidden"}>
            <AppearanceSection
              isActive={section === "appearance"}
              config={config}
              resolvedThemeMode={resolvedThemeMode}
              onSetTheme={onSetTheme}
              onPatchOverlay={onPatchOverlay}
              onPatchConfig={onPatchConfig}
              onNotice={onNotice}
            />
          </div>

          <div className={section === "asr" ? "flex flex-col" : "hidden"}>
            <AsrSection
              config={config}
              onPatchConfig={onPatchConfig}
              onNotice={onNotice}
              onPickOpenFile={onPickOpenFile}
            />
          </div>

          <div className={section === "translation" ? "flex flex-col" : "hidden"}>
            <TranslationSection
              config={config}
              onPatchConfig={onPatchConfig}
              onUpsertProvider={onUpsertTranslationProvider}
              onDeleteProvider={onDeleteTranslationProvider}
              onNotice={onNotice}
              onTestProviderEndpoint={onTestProviderEndpoint}
            />
          </div>

          <div className={section === "dictionaries" ? "flex flex-col" : "hidden"}>
            <DictionariesSection
              onNotice={onNotice}
              onPickOpenFile={onPickOpenFile}
            />
          </div>

          <div className={section === "system" ? "flex flex-col" : "hidden"}>
            <SystemSection
              isActive={section === "system"}
              config={config}
              appDataDir={appDataDir}
              isPortable={isPortable}
              isCaptureRunning={isCaptureRunning}
              onPatchConfig={onPatchConfig}
              onUpdateShortcuts={onUpdateShortcuts}
              onReopenOnboarding={onReopenOnboarding}
              onNotice={onNotice}
              onOpenDataDir={onOpenDataDir}
            />
          </div>
        </div>
      </ScrollArea>
    </section>
  );
}
