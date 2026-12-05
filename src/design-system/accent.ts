export type ResolvedThemeMode = "light" | "dark";

export type BuiltinAccentPresetId =
  | "shiro"
  | "sakura"
  | "mint"
  | "fuji"
  | "ruri"
  | "kohaku"
  | "himawari"
  | "sumi";

export type AccentPresetId = BuiltinAccentPresetId | "custom";

export interface OshiAccentPreset {
  id: BuiltinAccentPresetId;
  name: string;
  jp: string;
  hex: string;
  isShiro?: boolean;
}

export interface AccentPalette {
  solid: string;
  hover: string;
  onSolid: string;
  text: string;
  soft: string;
  softStrong: string;
  border: string;
  ring: string;
  overlayAccent: string;
  overlaySoft: string;
  solidContrast: number;
  textContrast: number;
  guardrailNote: string;
  seedHex: string;
}

export const OSHI_PRESETS: readonly OshiAccentPreset[] = [
  { id: "shiro", name: "纯白", jp: "白", hex: "#F1F2F6", isShiro: true },
  { id: "sakura", name: "樱霞粉", jp: "桜", hex: "#E0759A" },
  { id: "mint", name: "薄荷青", jp: "薄荷", hex: "#3DB49E" },
  { id: "fuji", name: "藤花紫", jp: "藤", hex: "#8B74D6" },
  { id: "ruri", name: "琉璃蓝", jp: "瑠璃", hex: "#4D84D8" },
  { id: "kohaku", name: "琥珀橙", jp: "琥珀", hex: "#DC8243" },
  { id: "himawari", name: "向日葵金", jp: "向日葵", hex: "#DFB03A" },
  { id: "sumi", name: "素墨灰", jp: "墨", hex: "#4A505C" },
] as const;

export const SURFACE_BG_BY_MODE: Record<ResolvedThemeMode, string> = {
  light: "#FFFFFF",
  dark: "#161924",
};

interface Rgb {
  r: number;
  g: number;
  b: number;
}

interface Oklch {
  L: number;
  C: number;
  H: number;
}

function clamp(v: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, v));
}

export function normalizeHex(input: string, fallback = "#4D84D8"): string {
  let clean = input.trim().replace(/^#/, "");
  if (clean.length === 3) {
    clean = clean
      .split("")
      .map((c) => c + c)
      .join("");
  }
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) {
    return fallback;
  }
  return `#${clean.toUpperCase()}`;
}

function hexToRgb(hex: string): Rgb {
  const clean = normalizeHex(hex).slice(1);
  return {
    r: parseInt(clean.slice(0, 2), 16) / 255,
    g: parseInt(clean.slice(2, 4), 16) / 255,
    b: parseInt(clean.slice(4, 6), 16) / 255,
  };
}

function rgbToHex({ r, g, b }: Rgb): string {
  const toHex = (c: number) =>
    Math.round(clamp(c, 0, 1) * 255)
      .toString(16)
      .padStart(2, "0")
      .toUpperCase();
  return `#${toHex(r)}${toHex(g)}${toHex(b)}`;
}

function srgbToLinear(c: number): number {
  return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
}

function linearToSrgb(c: number): number {
  if (c <= 0) return 0;
  if (c >= 1) return 1;
  return c <= 0.0031308 ? 12.92 * c : 1.055 * Math.pow(c, 1 / 2.4) - 0.055;
}

export function relativeLuminance(hex: string): number {
  const { r, g, b } = hexToRgb(hex);
  return (
    0.2126 * srgbToLinear(r) +
    0.7152 * srgbToLinear(g) +
    0.0722 * srgbToLinear(b)
  );
}

export function contrastRatio(hexA: string, hexB: string): number {
  const la = relativeLuminance(hexA);
  const lb = relativeLuminance(hexB);
  const lighter = Math.max(la, lb);
  const darker = Math.min(la, lb);
  return (lighter + 0.05) / (darker + 0.05);
}

function rgbToOklch(rgb: Rgb): Oklch {
  const r = srgbToLinear(rgb.r);
  const g = srgbToLinear(rgb.g);
  const b = srgbToLinear(rgb.b);

  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);

  const L = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const bk = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;

  const C = Math.sqrt(a * a + bk * bk);
  let H = (Math.atan2(bk, a) * 180) / Math.PI;
  if (H < 0) H += 360;
  return { L, C, H };
}

function oklchToLinearRgb(L: number, C: number, H: number): Rgb {
  const hRad = (H * Math.PI) / 180;
  const a = C * Math.cos(hRad);
  const bk = C * Math.sin(hRad);

  const l_ = L + 0.3963377774 * a + 0.2158037573 * bk;
  const m_ = L - 0.1055613458 * a - 0.0638541728 * bk;
  const s_ = L - 0.0894841775 * a - 1.291485548 * bk;

  const l = l_ * l_ * l_;
  const m = m_ * m_ * m_;
  const s = s_ * s_ * s_;

  return {
    r: +4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    g: -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    b: -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  };
}

function inSrgbGamut(lin: Rgb): boolean {
  const eps = 0.0005;
  return (
    lin.r >= -eps &&
    lin.r <= 1 + eps &&
    lin.g >= -eps &&
    lin.g <= 1 + eps &&
    lin.b >= -eps &&
    lin.b <= 1 + eps
  );
}

function oklchToHex(L: number, C: number, H: number): string {
  const safeL = clamp(L, 0.01, 0.99);
  const safeC = Math.max(0, C);
  let lin = oklchToLinearRgb(safeL, safeC, H);
  if (!inSrgbGamut(lin)) {
    let lo = 0;
    let hi = safeC;
    for (let i = 0; i < 16; i += 1) {
      const mid = (lo + hi) / 2;
      if (inSrgbGamut(oklchToLinearRgb(safeL, mid, H))) {
        lo = mid;
      } else {
        hi = mid;
      }
    }
    lin = oklchToLinearRgb(safeL, lo, H);
  }
  return rgbToHex({
    r: linearToSrgb(lin.r),
    g: linearToSrgb(lin.g),
    b: linearToSrgb(lin.b),
  });
}

function hexToRgba(hex: string, alpha: number): string {
  const { r, g, b } = hexToRgb(hex);
  return `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${alpha})`;
}

function solveLightnessForContrast(params: {
  H: number;
  C: number;
  startL: number;
  bgHex: string;
  minRatio: number;
  direction: 1 | -1;
}): { L: number; hex: string; ratio: number } {
  let L = clamp(params.startL, 0.14, 0.94);
  let hex = oklchToHex(L, params.C, params.H);
  let ratio = contrastRatio(hex, params.bgHex);
  if (ratio >= params.minRatio) return { L, hex, ratio };

  for (let step = 0; step < 50; step += 1) {
    L = clamp(L + params.direction * 0.016, 0.12, 0.96);
    hex = oklchToHex(L, params.C, params.H);
    ratio = contrastRatio(hex, params.bgHex);
    if (ratio >= params.minRatio) return { L, hex, ratio };
  }
  return { L, hex, ratio };
}

export function deriveAccentPalette(options: {
  presetId: string;
  customHex: string;
  mode: ResolvedThemeMode;
  surfaceBgHex?: string;
}): AccentPalette {
  const { presetId, customHex, mode } = options;
  const isDark = mode === "dark";
  const surfaceBgHex = options.surfaceBgHex ?? SURFACE_BG_BY_MODE[mode];

  const preset = OSHI_PRESETS.find((p) => p.id === presetId);
  const seedHex =
    presetId === "custom"
      ? normalizeHex(customHex)
      : (preset?.hex ?? "#F1F2F6");
  const seedOklch = rgbToOklch(hexToRgb(seedHex));

  const isShiroLike =
    presetId === "shiro" ||
    (presetId === "custom" && seedOklch.L > 0.91 && seedOklch.C < 0.025);
  const isSumiLike =
    presetId === "sumi" ||
    (presetId === "custom" && seedOklch.L < 0.45 && seedOklch.C < 0.025);

  if (isShiroLike) {
    if (isDark) {
      const solid = "#F1F2F6";
      const onSolid = "#14161B";
      const text = "#F3F4F8";
      return {
        solid,
        hover: "#FFFFFF",
        onSolid,
        text,
        soft: "rgba(241, 242, 246, 0.13)",
        softStrong: "rgba(241, 242, 246, 0.21)",
        border: "rgba(241, 242, 246, 0.30)",
        ring: "rgba(241, 242, 246, 0.42)",
        overlayAccent: "#F2F3F7",
        overlaySoft: "rgba(242, 243, 247, 0.18)",
        solidContrast: contrastRatio(solid, onSolid),
        textContrast: contrastRatio(text, surfaceBgHex),
        guardrailNote: "深色珠白实底 · 深墨文字",
        seedHex,
      };
    }

    const solid = "#2C3039";
    const onSolid = "#FFFFFF";
    const text = "#252932";
    return {
      solid,
      hover: "#1F232B",
      onSolid,
      text,
      soft: "rgba(44, 48, 57, 0.075)",
      softStrong: "rgba(44, 48, 57, 0.13)",
      border: "rgba(44, 48, 57, 0.24)",
      ring: "rgba(44, 48, 57, 0.30)",
      overlayAccent: "#F2F3F7",
      overlaySoft: "rgba(242, 243, 247, 0.18)",
      solidContrast: contrastRatio(solid, onSolid),
      textContrast: contrastRatio(text, surfaceBgHex),
      guardrailNote: "浅色银墨映射 · 防白底失焦",
      seedHex,
    };
  }

  if (isSumiLike) {
    if (isDark) {
      const solid = "#C8CDD8";
      const onSolid = "#14161B";
      const text = "#D6DBE6";
      return {
        solid,
        hover: "#DCE0EA",
        onSolid,
        text,
        soft: "rgba(200, 205, 216, 0.14)",
        softStrong: "rgba(200, 205, 216, 0.22)",
        border: "rgba(200, 205, 216, 0.28)",
        ring: "rgba(200, 205, 216, 0.36)",
        overlayAccent: "#D6DBE6",
        overlaySoft: "rgba(214, 219, 230, 0.18)",
        solidContrast: contrastRatio(solid, onSolid),
        textContrast: contrastRatio(text, surfaceBgHex),
        guardrailNote: "深色银墨提亮 · WCAG AA+",
        seedHex,
      };
    }

    const solid = "#373C47";
    const onSolid = "#FFFFFF";
    const text = "#2E333D";
    return {
      solid,
      hover: "#262A33",
      onSolid,
      text,
      soft: "rgba(55, 60, 71, 0.085)",
      softStrong: "rgba(55, 60, 71, 0.15)",
      border: "rgba(55, 60, 71, 0.24)",
      ring: "rgba(55, 60, 71, 0.32)",
      overlayAccent: "#D6DBE6",
      overlaySoft: "rgba(214, 219, 230, 0.18)",
      solidContrast: contrastRatio(solid, onSolid),
      textContrast: contrastRatio(text, surfaceBgHex),
      guardrailNote: "浅色素墨实底 · WCAG AA+",
      seedHex,
    };
  }

  const H = seedOklch.H;
  const isWarmYellow = H >= 64 && H <= 116;
  const darkInk = "#161512";
  const pureWhite = "#FFFFFF";

  let solid: string;
  let hover: string;
  let onSolid: string;
  let text: string;
  let guardrailNote = "OKLCH 自动平衡 · WCAG AA";

  if (isDark) {
    const solidC = clamp(seedOklch.C, 0.06, 0.155);
    const startL = isWarmYellow
      ? clamp(seedOklch.L, 0.78, 0.85)
      : clamp(seedOklch.L, 0.72, 0.8);
    const solvedSolid = solveLightnessForContrast({
      H,
      C: solidC,
      startL,
      bgHex: darkInk,
      minRatio: 6.0,
      direction: 1,
    });
    solid = solvedSolid.hex;
    hover = oklchToHex(
      clamp(solvedSolid.L + 0.045, 0.2, 0.94),
      solidC * 0.96,
      H,
    );
    onSolid = darkInk;

    const solvedText = solveLightnessForContrast({
      H,
      C: clamp(seedOklch.C, 0.06, 0.145),
      startL: Math.max(solvedSolid.L, 0.76),
      bgHex: surfaceBgHex,
      minRatio: 5.2,
      direction: 1,
    });
    text = solvedText.hex;
  } else {
    const solidC = clamp(seedOklch.C, 0.06, 0.165);
    if (isWarmYellow && seedOklch.L >= 0.64) {
      const goldC = clamp(seedOklch.C, 0.1, 0.155);
      const solvedGold = solveLightnessForContrast({
        H,
        C: goldC,
        startL: clamp(seedOklch.L, 0.78, 0.83),
        bgHex: darkInk,
        minRatio: 7.5,
        direction: 1,
      });
      solid = solvedGold.hex;
      hover = oklchToHex(clamp(solvedGold.L - 0.045, 0.2, 0.92), goldC, H);
      onSolid = darkInk;
      guardrailNote = "暖金深墨前景 · 防亮黄发糊";
    } else {
      const solvedSolid = solveLightnessForContrast({
        H,
        C: solidC,
        startL: clamp(seedOklch.L, 0.44, 0.56),
        bgHex: pureWhite,
        minRatio: 4.75,
        direction: -1,
      });
      solid = solvedSolid.hex;
      hover = oklchToHex(clamp(solvedSolid.L - 0.05, 0.16, 0.88), solidC, H);
      onSolid = pureWhite;
    }

    const solvedText = solveLightnessForContrast({
      H,
      C: clamp(seedOklch.C, 0.06, isWarmYellow ? 0.13 : 0.155),
      startL: isWarmYellow ? 0.52 : clamp(seedOklch.L - 0.06, 0.38, 0.52),
      bgHex: surfaceBgHex,
      minRatio: 4.8,
      direction: -1,
    });
    text = solvedText.hex;
  }

  const overlaySolved = solveLightnessForContrast({
    H,
    C: clamp(seedOklch.C, 0.06, 0.15),
    startL: 0.79,
    bgHex: "#12141B",
    minRatio: 6.2,
    direction: 1,
  });

  const softAlpha = isDark ? 0.15 : 0.1;
  const softStrongAlpha = isDark ? 0.24 : 0.17;
  const borderAlpha = isDark ? 0.34 : 0.28;
  const ringAlpha = isDark ? 0.42 : 0.32;

  return {
    solid,
    hover,
    onSolid,
    text,
    soft: hexToRgba(isDark ? solid : text, softAlpha),
    softStrong: hexToRgba(isDark ? solid : text, softStrongAlpha),
    border: hexToRgba(isDark ? solid : text, borderAlpha),
    ring: hexToRgba(isDark ? solid : text, ringAlpha),
    overlayAccent: overlaySolved.hex,
    overlaySoft: hexToRgba(overlaySolved.hex, 0.2),
    solidContrast: contrastRatio(solid, onSolid),
    textContrast: contrastRatio(text, surfaceBgHex),
    guardrailNote,
    seedHex,
  };
}
