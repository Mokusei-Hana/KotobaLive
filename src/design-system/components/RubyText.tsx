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
  overlayStyle?: boolean;
  onTokenClick?: (token: RubyToken, event: MouseEvent<HTMLSpanElement>) => void;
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
  overlayStyle = false,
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

          const isSelected = selectedSurface === token.surface;
          const tokenClasses = overlayStyle
            ? isSelected
              ? "bg-[var(--overlay-soft)] border-b border-[var(--overlay-accent)] text-white"
              : "border-b border-dotted border-white/35 hover:bg-[var(--overlay-soft)] hover:border-[var(--overlay-accent)]"
            : isSelected
              ? "bg-[var(--accent-soft-strong)] border-b border-[var(--accent-solid)] text-[var(--accent-text)]"
              : "border-b border-dashed border-transparent hover:bg-[var(--accent-soft)] hover:border-[var(--accent-border)]";

          return (
            <span
              key={`${token.surface}-${idx}`}
              role="button"
              tabIndex={0}
              onClick={(event) => onTokenClick(token, event)}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  onTokenClick(
                    token,
                    event as unknown as MouseEvent<HTMLSpanElement>,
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
