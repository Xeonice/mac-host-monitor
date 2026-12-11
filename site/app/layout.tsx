import type { Metadata } from 'next';
import React from 'react';
import { SITE_URL } from '../lib/i18n';
import './globals.css';

export const metadata: Metadata = {
  title: 'Mac Host Monitor — Native Multi-Mac Fleet Control Plane for Humans & AI Agents',
  description:
    'Open-source GPLv3 macOS monitoring hub & zero-port outbound sub-node pairing combining Apple Silicon telemetry, 30-day local SQLite rollups, composable probes, VictoriaLogs, prebuilt atomic updates, and read-only 20-tool fleet MCP.',
  metadataBase: new URL(SITE_URL),
  alternates: {
    canonical: SITE_URL,
    types: {
      'text/markdown': '/install.md',
    },
  },
  openGraph: {
    title: 'Mac Host Monitor — One Hub Mac for Your Entire Mac Fleet',
    description:
      'Zero-port sub-node pairing (MHM-XXXX-YYYY), Apple Silicon telemetry, composable service probes, VictoriaLogs, background atomic updates, and deterministic mhm CLI + read-only 20-tool fleet MCP.',
    url: SITE_URL,
    type: 'website',
    images: [{ url: '/screenshots/overview-light.png', width: 2880, height: 1800 }],
  },
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="zh-CN" suppressHydrationWarning>
      <head>
        <link rel="alternate" type="text/markdown" href="/install.md" title="AI Agent Install Guide" />
        <link rel="alternate" type="text/plain" href="/llms.txt" title="LLMs Index" />
      </head>
      <body>{children}</body>
    </html>
  );
}
