import { createRoot } from "react-dom/client";
import "./app/fonts.css";
import "./app/theme.css";
import "./shared/ui/ui.css";
import "./app/app.css";
import { App } from "./app/App";
const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);
