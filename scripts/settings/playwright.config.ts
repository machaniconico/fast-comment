import { defineConfig } from '@playwright/test';

const supplied = process.env.FAST_COMMENT_SETTINGS_FIXTURE_URL;
const url = supplied || 'http://127.0.0.1:5287/scripts/settings/fixture.html';
process.env.FAST_COMMENT_SETTINGS_FIXTURE_URL = url;

export default defineConfig({
  testMatch: ['yukari-seika.spec.ts', 'multi-backend-tts.spec.ts'],
  timeout: 45000,
  webServer: supplied ? undefined : {
    cwd: process.cwd(),
    command: 'pnpm dev --host 127.0.0.1 --port 5287',
    url,
    reuseExistingServer: true,
  },
});
