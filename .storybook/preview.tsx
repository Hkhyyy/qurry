import type { Preview } from "@storybook/react-vite";
import { useEffect } from "react";
import "../src/App.css";
import "../src/ui/tokens.css";
import "../src/ui/ui.css";
import { initShared } from "../src/lib/shared";
import { setFont } from "../src/lib/prefs";
import { setTabLimit } from "../src/lib/tabLimit";
import { BUILT_IN, previewTheme } from "../src/lib/theme";

// Switch the theme from the top toolbar: every built-in theme (the app's Settings › Appearance › Theme draws it the same way)
const preview: Preview = {
  globalTypes: {
    theme: {
      description: "Theme",
      toolbar: { title: "Theme", icon: "paintbrush", items: BUILT_IN.map((t) => ({ value: t.id, title: t.name })), dynamicTitle: true },
    },
  },
  initialGlobals: { theme: "dark" },
  parameters: { layout: "padded", backgrounds: { disable: true } },
  // Shared WASM, awaited so stories can call shared() (main.tsx starts it without waiting; loaded once, later stories reuse it)
  loaders: [async () => (await initShared(), {})],
  // Fonts and the tab limit are saved like in the app: reset them so a story that sets one doesn't leave it for later stories
  beforeEach: () => {
    setFont("grid", { family: "" });
    setTabLimit(null);
  },
  decorators: [
    (Story, ctx) => {
      const theme = ctx.globals.theme as string;
      useEffect(() => {
        previewTheme(BUILT_IN.find((t) => t.id === theme) ?? BUILT_IN[0]);
      }, [theme]);
      return (
        <div style={{ minHeight: "100vh", padding: 16, margin: -16, background: "var(--ui-bg)", color: "var(--ui-text)", fontFamily: "-apple-system, BlinkMacSystemFont, Inter, sans-serif", fontSize: 13 }}>
          <Story />
        </div>
      );
    },
  ],
};
export default preview;
