import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@/index.css";
import "./astryx.css";
import { MainApp } from "./App";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <MainApp />
  </StrictMode>,
);
