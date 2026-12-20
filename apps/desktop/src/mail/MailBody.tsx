import { useEffect, useMemo, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { live } from "./api";
import { textToHtml } from "./format";

/**
 * Renders a message body safely:
 * - sandboxed iframe WITHOUT allow-scripts (the HTML is also sanitised on the Rust side);
 * - its own CSP: nothing loads from the network unless the user allowed remote pictures;
 * - links open in the system browser, never inside the app.
 * Simple messages follow the theme; designed newsletters render on a light "paper" background.
 */
export function MailBody({ html, text, allowRemote, paper }: { html: string | null; text: string | null; allowRemote: boolean; paper: boolean }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [height, setHeight] = useState(120);

  const doc = useMemo(() => {
    const css = getComputedStyle(document.documentElement);
    const color = paper ? "#1f2330" : css.getPropertyValue("--color-neutral-200").trim() || "#e4e7f5";
    const link = paper ? "#4b3fb5" : css.getPropertyValue("--color-accent").trim() || "#9184d9";
    const body = html ?? (text ? `<div style="white-space:pre-wrap">${textToHtml(text)}</div>` : "");
    const csp = `default-src 'none'; style-src 'unsafe-inline'; font-src data:; img-src data: ${allowRemote ? "https: http:" : ""}`;
    // The frame must declare the same colour scheme as the app, or the browser paints it opaque white.
    const scheme = paper ? "light" : document.documentElement.style.colorScheme || "dark";
    return `<!doctype html><html><head><meta charset="utf-8">
<meta name="color-scheme" content="${scheme}">
<meta http-equiv="Content-Security-Policy" content="${csp}">
<base target="_blank">
<style>
  :root{color-scheme:${scheme}}
  html,body{margin:0;padding:0;background:${paper ? "#ffffff" : "transparent"};}
  body{font:14px/1.65 "Inter Variable",Inter,system-ui,sans-serif;color:${color};word-wrap:break-word;overflow-wrap:anywhere;padding:${paper ? "16px" : "0"};}
  a{color:${link};}
  img{max-width:100%;height:auto;}
  table{max-width:100%;}
  blockquote{margin:8px 0;padding-left:12px;border-left:2px solid ${paper ? "#ccc" : "rgba(128,128,140,.4)"};color:inherit;opacity:.85}
  pre{white-space:pre-wrap}
</style></head><body>${body}</body></html>`;
  }, [html, text, allowRemote, paper]);

  useEffect(() => {
    const frame = ref.current;
    if (!frame) return;
    let ro: ResizeObserver | undefined;
    const onLoad = () => {
      const d = frame.contentDocument;
      if (!d) return;
      const measure = () => setHeight(Math.max(60, d.documentElement.scrollHeight));
      measure();
      ro = new ResizeObserver(measure);
      ro.observe(d.body);
      d.addEventListener("click", (e) => {
        const a = (e.target as Element | null)?.closest?.("a");
        if (!a) return;
        e.preventDefault();
        const href = a.getAttribute("href") ?? "";
        if (/^(https?:|mailto:|tel:)/i.test(href)) {
          if (live) void openUrl(href);
          else window.open(href, "_blank", "noopener");
        }
      });
    };
    frame.addEventListener("load", onLoad);
    return () => {
      frame.removeEventListener("load", onLoad);
      ro?.disconnect();
    };
  }, [doc]);

  return (
    <iframe
      ref={ref}
      className="mk-body-frame"
      data-paper={paper}
      title="message"
      // No allow-scripts: content can never run code. allow-same-origin lets the app measure height and intercept links.
      sandbox="allow-same-origin"
      srcDoc={doc}
      style={{ height }}
    />
  );
}

/** Newsletters and designed mail bring their own colours; show them on paper instead of forcing the theme. */
export function looksDesigned(html: string | null): boolean {
  if (!html) return false;
  return /bgcolor=|background(-color)?\s*:|<table[^>]+(width|bgcolor)/i.test(html);
}
