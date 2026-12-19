import { defineConfig } from "vite";

// BASE is the path the site is served from: "/" locally, "/stellar-rwa-cdp/" on GitHub Pages.
export default defineConfig({ base: process.env.BASE ?? "/", server: { port: 5174 } });
