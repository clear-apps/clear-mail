import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@fontsource-variable/inter";
import "@phosphor-icons/web/regular";
import "@phosphor-icons/web/fill";
import "@clear/ui/src/styles/nocturne.css";
import "@clear/ui/src/styles/shell.css";
import "./i18n";
import { App } from "./App";
import { loadTheme, setTheme } from "./shell/theme";

// Apply the saved theme before the first render so there's no flash of the default theme.
setTheme(loadTheme());

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
