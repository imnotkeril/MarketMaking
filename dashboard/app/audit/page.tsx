/**
 * PAGE 7: Audit Log (§9 Page 7).
 * Filterable event table (alerts + fills) with CSV/JSON export.
 */
"use client";

import { AuditLog } from "@/components/panels/AuditLog";

export default function AuditLogPage() {
  return (
    <div className="p-2 h-full">
      <AuditLog />
    </div>
  );
}
