/**
 * PAGE 15b: one lab hypothesis (F4-08): statement, result, grid, exposure to rules 1-5,
 * folds, out-of-sample equity and a sample of trades. `?v=` picks a version.
 */
"use client";

import { useSearchParams } from "next/navigation";
import { LabDetailView } from "@/components/lab/LabDetailView";

function decoded(id: string): string {
  try {
    return decodeURIComponent(id);
  } catch {
    return id;
  }
}

export default function LabHypothesisPage({ params }: { params: { id: string } }) {
  const id = decoded(params.id);
  const v = Number(useSearchParams().get("v"));
  const version = Number.isInteger(v) && v > 0 ? v : undefined;
  return <LabDetailView key={`${id}@${version ?? ""}`} id={id} version={version} />;
}
