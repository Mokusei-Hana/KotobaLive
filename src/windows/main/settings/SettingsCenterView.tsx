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
    icon: <Palette className="h-3.5 w-3.5" strokeWidth={1.5} />,
  },
  {
    value: "asr",
    label: "语音识别",
    icon: <AudioLines className="h-3.5 w-3.5" strokeWidth={1.5} />,
  },
  {
    value: "translation",
    label: "翻译与 AI 解析",
    icon: <Languages className="h-3.5 w-3.5" strokeWidth={1.5} />,
  },
  {
    value: "dictionaries",
    label: "离线词典",
    icon: <BookOpen className="h-3.5 w-3.5" strokeWidth={1.5} />,
  },
  {
    value: "system",
    label: "快捷键与存储",
    icon: <Keyboard className="h-3.5 w-3.5" strokeWidth={1.5} />,
  },
];

const SECTION_HINTS: Record<SettingsSectionId, string> = {
  appearance: "主题明暗、8 组日系推色与悬浮字幕实时可视化预览",
  asr: "本地多后端 Whisper 模型库与云端流式识别配置",
  translation: "全局共享服务商端点池、双角色模型与高级 Prompt 模板",
  dictionaries: "内置词典与 Yomitan 离线词典导入及查询排序",
  system: "全局快捷键录制、临时音频配额管理与首次引导",
};

export function SettingsCenterView({
  config,
  resolvedThemeMode,
  appDataDir,
  isPortable,
  initialSection = "appearance",
  onSaveConfig,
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

      {/* Scrollable Airy Section Viewport */}
      <ScrollArea className="min-h-0 flex-1 pr-1">
        <div className="mx-auto flex w-full max-w-4xl flex-col pb-6">
          {section === "appearance" && (
            <AppearanceSection
              config={config}
              resolvedThemeMode={resolvedThemeMode}
              onSaveConfig={onSaveConfig}
              onNotice={onNotice}
            />
          )}

          {section === "asr" && (
            <AsrSection
              config={config}
              onSaveConfig={onSaveConfig}
              onNotice={onNotice}
              onPickOpenFile={onPickOpenFile}
            />
          )}

          {section === "translation" && (
            <TranslationSection
              config={config}
              onSaveConfig={onSaveConfig}
              onNotice={onNotice}
              onTestProviderEndpoint={onTestProviderEndpoint}
            />
          )}

          {section === "dictionaries" && (
            <DictionariesSection
              onNotice={onNotice}
              onPickOpenFile={onPickOpenFile}
            />
          )}

          {section === "system" && (
            <SystemSection
              config={config}
              appDataDir={appDataDir}
              isPortable={isPortable}
              onSaveConfig={onSaveConfig}
              onReopenOnboarding={onReopenOnboarding}
              onNotice={onNotice}
              onOpenDataDir={onOpenDataDir}
            />
          )}
        </div>
      </ScrollArea>
    </section>
  );
}
