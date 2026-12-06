import type { MouseEvent } from "react";

export interface RubySegment {
  text: string;
  reading?: string | null;
}

export interface RubyToken {
  surface: string;
  lemma?: string;
  reading?: string;
  pos?: string;
  ruby: RubySegment[];
  lookup_able: boolean;
}

export interface RubyTextProps {
  tokens?: RubyToken[];
  segments?: RubySegment[];
  showFurigana?: boolean;
  selectedSurface?: string | null;
  selectedTokenIndex?: number | null;
  overlayStyle?: boolean;
  useAccentHighlight?: boolean;
  onTokenClick?: (
    token: RubyToken,
    event: MouseEvent<HTMLSpanElement>,
    tokenIndex: number,
  ) => void;
  className?: string;
}

function renderSegments(segments: RubySegment[], showFurigana: boolean) {
  return segments.map((seg, idx) =>
    seg.reading && showFurigana ? (
      <ruby key={`${seg.text}-${idx}`}>
        {seg.text}
        <rt>{seg.reading}</rt>
      </ruby>
    ) : (
      <span key={`${seg.text}-${idx}`}>{seg.text}</span>
    ),
  );
}

export function RubyText({
  tokens,
  segments,
  showFurigana = true,
  selectedSurface = null,
  selectedTokenIndex = null,
  overlayStyle = false,
  useAccentHighlight = true,
  onTokenClick,
  className = "",
}: RubyTextProps) {
  if (tokens && tokens.length > 0) {
    return (
      <span className={`kl-font-jp leading-[1.72] ${className}`}>
        {tokens.map((token, idx) => {
          const content = renderSegments(token.ruby, showFurigana);
          if (!token.lookup_able || !onTokenClick) {
            return <span key={`${token.surface}-${idx}`}>{content}</span>;
          }

          const isSelected =
            selectedTokenIndex !== null
              ? selectedTokenIndex === idx
              : selectedSurface === token.surface;

          const tokenClasses = overlayStyle
            ? useAccentHighlight
              ? isSelected
                ? "bg-[var(--overlay-soft)] border-b border-[var(--overlay-accent)] text-white"
                : "border-b border-dotted border-white/25 hover:bg-[var(--overlay-soft)] hover:border-[var(--overlay-accent)]"
              : isSelected
                ? "bg-white/20 border-b border-white/85 text-white"
                : "border-b border-dotted border-white/25 hover:bg-white/14 hover:border-white/70"
            : isSelected
              ? "bg-[var(--accent-soft-strong)] border-b border-[var(--accent-solid)] text-[var(--accent-text)]"
              : "border-b border-dashed border-transparent hover:bg-[var(--accent-soft)] hover:border-[var(--accent-border)]";

          return (
            <span
              key={`${token.surface}-${idx}`}
              role="button"
              tabIndex={0}
              onClick={(event) => onTokenClick(token, event, idx)}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  onTokenClick(
                    token,
                    event as unknown as MouseEvent<HTMLSpanElement>,
                    idx,
                  );
                }
              }}
              className={`inline cursor-pointer rounded-[4px] px-[2px] -mx-[1px] transition-[background-color,border-color,color] duration-[130ms] ${tokenClasses}`}
            >
              {content}
            </span>
          );
        })}
      </span>
    );
  }

  return (
    <span className={`kl-font-jp leading-[1.72] ${className}`}>
      {segments ? renderSegments(segments, showFurigana) : null}
    </span>
  );
}
