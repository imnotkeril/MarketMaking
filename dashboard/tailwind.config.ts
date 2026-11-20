import type { Config } from "tailwindcss";

const config: Config = {
  darkMode: "class",
  content: [
    "./pages/**/*.{js,ts,jsx,tsx,mdx}",
    "./components/**/*.{js,ts,jsx,tsx,mdx}",
    "./app/**/*.{js,ts,jsx,tsx,mdx}",
  ],
  theme: {
    extend: {
      colors: {
        // §12.1 background scale
        bg: {
          primary: "#0d0d0d",
          secondary: "#111111",
          tertiary: "#1a1a1a",
          border: "#2a2a2a",
        },
        // semantic trading colors
        buy: "#00ff88",
        sell: "#ff4444",
        warn: "#ffcc00",
        info: "#4488ff",
        // teal accent for panel titles / accent bars (reference look)
        accent: "#2dd4bf",
        neutral: "#888888",
        // regime colors
        regime: {
          ranging: "#9966ff",
          trending: "#00cc66",
          chaotic: "#ff6644",
        },
        // text scale
        text: {
          primary: "#ffffff",
          secondary: "#aaaaaa",
          muted: "#555555",
        },
      },
      fontFamily: {
        data: ["var(--font-jetbrains-mono)", "JetBrains Mono", "monospace"],
        ui: ["var(--font-inter)", "Inter", "system-ui", "sans-serif"],
      },
      fontSize: {
        xs: ["10px", { lineHeight: "14px" }],
        sm: ["12px", { lineHeight: "16px" }],
        base: ["14px", { lineHeight: "20px" }],
        lg: ["16px", { lineHeight: "22px" }],
        xl: ["20px", { lineHeight: "26px" }],
        "2xl": ["28px", { lineHeight: "34px" }],
        "3xl": ["36px", { lineHeight: "42px" }],
      },
      animation: {
        "blink-slow": "blink 1.2s step-start infinite",
        "pulse-fast": "pulse 0.8s cubic-bezier(0.4, 0, 0.6, 1) infinite",
      },
      keyframes: {
        blink: {
          "50%": { opacity: "0" },
        },
      },
    },
  },
  plugins: [],
};
export default config;
