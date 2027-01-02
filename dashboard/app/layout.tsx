import type { Metadata } from "next";
import { Inter, JetBrains_Mono } from "next/font/google";
import "./globals.css";
import { TopBar } from "@/components/layout/TopBar";
import { NavBar } from "@/components/layout/NavBar";
import { AppShell } from "@/components/layout/AppShell";
import { BotDownNote } from "@/components/layout/BotDownNote";

const inter = Inter({
  subsets: ["latin"],
  variable: "--font-inter",
  display: "swap",
});

const jetbrainsMono = JetBrains_Mono({
  subsets: ["latin"],
  variable: "--font-jetbrains-mono",
  display: "swap",
});

export const metadata: Metadata = {
  title: "MM Bot — Live Trading",
  description: "ETH/USDC market-making bot dashboard (paper trading)",
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html lang="en" className={`${inter.variable} ${jetbrainsMono.variable}`}>
      <body className="antialiased flex flex-col h-screen overflow-hidden">
        <AppShell>
          <TopBar />
          <NavBar />
          <main className="flex-1 overflow-auto">
            <BotDownNote />
            {children}
          </main>
        </AppShell>
      </body>
    </html>
  );
}
