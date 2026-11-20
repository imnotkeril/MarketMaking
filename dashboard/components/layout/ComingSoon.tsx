/**
 * ComingSoon — stub placeholder for Pages 2,3,4,5,7,8 (SPEC §6 non-goals).
 * Renders without error, present in nav, no panel logic.
 */
interface ComingSoonProps {
  pageName: string;
  description: string;
}

export function ComingSoon({ pageName, description }: ComingSoonProps) {
  return (
    <div className="flex items-center justify-center h-full p-8">
      <div className="panel max-w-lg w-full">
        <div className="panel-header">
          <h1 className="panel-title">{pageName}</h1>
          <span className="font-data text-xs uppercase tracking-wide text-text-muted border border-bg-border rounded-sm px-1.5 py-0.5">
            Phase 2
          </span>
        </div>
        <div className="panel-body flex flex-col items-center justify-center gap-3 py-12 text-center">
          <span className="font-ui text-2xl text-text-muted">Coming Soon</span>
          <p className="font-ui text-sm text-text-secondary max-w-sm">{description}</p>
        </div>
      </div>
    </div>
  );
}
