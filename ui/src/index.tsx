import { createRoot } from "react-dom/client";
import "./app/fonts.css";
import "./app/theme.css";
import "./shared/ui/ui.css";
import "./app/app.css";
import { App } from "./app/App";
import { loadLanguage } from "./shared/i18n";
const root = document.getElementById("root");
// The page's language is known before anything renders: no flash of another language.
if (root) void loadLanguage().then(() => createRoot(root).render(<App />));
