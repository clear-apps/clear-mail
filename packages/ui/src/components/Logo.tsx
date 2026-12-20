import { useId, type CSSProperties } from "react";

/**
 * Clear logo: rounded tile with the cyan → blue gradient and a white open ring ("C" for Clear).
 * Drawn as shapes, not text, so it looks the same without any font.
 * `mail` adds the envelope used by the Clear Mail app icon.
 */
export function Logo({ size = 20, mail = false, style }: { size?: number; mail?: boolean; style?: CSSProperties }) {
  const id = useId().replace(/:/g, "");
  return (
    <svg role="img" aria-label="Clear" width={size} height={size} viewBox="0 0 512 512" style={{ flex: "none", ...style }}>
      <defs>
        <linearGradient id={`rk${id}`} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#22d3ee" />
          <stop offset="0.55" stopColor="#38bdf8" />
          <stop offset="1" stopColor="#3b82f6" />
        </linearGradient>
      </defs>
      <rect width="512" height="512" rx="104" fill={`url(#rk${id})`} />
      {mail ? (
        <>
          <path d="M268 112 A104 104 0 1 0 268 296" fill="none" stroke="#fff" strokeWidth="56" strokeLinecap="round" />
          <rect x="232" y="274" width="232" height="168" rx="30" fill="#fff" stroke="#2f6fe0" strokeWidth="18" />
          <path d="M262 312 L348 374 L434 312" fill="none" stroke="#2f6fe0" strokeWidth="20" strokeLinecap="round" strokeLinejoin="round" />
        </>
      ) : (
        <path d="M338 160 A126 126 0 1 0 338 352" fill="none" stroke="#fff" strokeWidth="68" strokeLinecap="round" />
      )}
    </svg>
  );
}
