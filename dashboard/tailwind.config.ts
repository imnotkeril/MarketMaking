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
          primary: "#070a0f",
          secondary: "#0c1118",
          tertiary: "#141b26",
          border: "#1e2633",
        },
        // semantic trading colors
        buy: "#3ddc84",
        sell: "#ff5c5c",
        warn: "#fbbf24",
        info: "#5aa9ff",
        // salmon accent: filled panel-title "tabs" (ref-2)
        accent: "#f0a6ac",
        neutral: "#8b95a7",
        // regime colors
        regime: {
          ranging: "#a78bfa",
          trending: "#4ade80",
          chaotic: "#fb7185",
        },
        // text scale
        text: {
          primary: "#e6e9ef",
          secondary: "#9aa4b2",
          muted: "#5d6878",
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
