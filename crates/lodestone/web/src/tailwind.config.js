// Palette and fonts from the Stitch "Matte Workstation" screen.
module.exports = {
  darkMode: "class",
  content: [__dirname + "/../index.html", __dirname + "/../app.js", __dirname + "/../pose3d.js"],
  theme: {
    extend: {
      colors: {
        surface: "#121417",
        "surface-container": "#171a1d",
        "surface-container-high": "#1c2024",
        "surface-container-highest": "#23282e",
        "surface-container-lowest": "#0d0f11",
        primary: "#9e8d74",
        sage: { 400: "#7d9b82", 500: "#6b8870", 600: "#5b7560" },
        taupe: { 300: "#b5a58e", 400: "#9e8d74", 500: "#887963" },
        silver: { 200: "#c7ccd2", 300: "#b4b9bf", 400: "#9ea5ad" },
        slate: { 500: "#616972", 600: "#495058", 700: "#343c46", 800: "#262b31" },
        rust: { 400: "#c9826b", 500: "#b0705a" },
        border: "#262b31",
        "border-subtle": "#1e2227",
        "border-focus": "#383f47",
      },
      fontFamily: {
        sans: ["Inter", "sans-serif"],
        mono: ["JetBrains Mono", "monospace"],
        display: ["Space Grotesk", "sans-serif"],
      },
    },
  },
  plugins: [require("@tailwindcss/forms")({ strategy: "class" })],
};
