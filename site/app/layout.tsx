import type { Metadata } from 'next';
import React from 'react';
import { SITE_URL } from '../lib/i18n';
import './globals.css';

export const metadata: Metadata = {
  title: 'Mac Host Monitor — Unified macOS Monitoring for Humans & AI Agents',
  description:
    'Open-source GPLv3 Apple-style macOS host monitor combining Apple Silicon telemetry, composable service probes, VictoriaLogs, Telegram alerts, and AI Agent one-prompt install.',
  metadataBase: new URL(SITE_URL),
  alternates: {
    canonical: SITE_URL,
    types: {
      'text/markdown': '/install.md',
    },
  },
  openGraph: {
    title: 'Mac Host Monitor — Unified macOS Monitoring for Humans & AI Agents',
    description:
      'One-prompt AI Agent installation, deterministic mhm CLI & optional stdio MCP, composable service probes, and unified VictoriaLogs.',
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
