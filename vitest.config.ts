import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// Component tests only. The store and contract tests keep running on node:test (`npm run test:frontend`).
export default defineConfig({
  plugins: [react()],
  test: {
    environment: "jsdom",
    include: ["tests/components/**/*.test.tsx"],
    setupFiles: ["tests/components/setup.ts"],
    restoreMocks: true,
  },
});
