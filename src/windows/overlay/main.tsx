import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@/index.css";
import { OverlayApp } from "./App";

document.documentElement.classList.add("overlay-window");

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <OverlayApp />
  </StrictMode>,
);
