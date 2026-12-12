import type { ReactNode } from "react";

export default function PageHeader({
  title,
  description,
  action,
}: {
  title: string;
  description: string;
  action?: ReactNode;
}) {
  return (
    <div className="mb-5 flex items-end justify-between gap-4">
      <div>
        <p className="text-[10px] font-medium uppercase tracking-[0.2em] text-cyan-200/45">
          JARVIS
        </p>
        <h1 className="mt-1.5 text-[24px] font-medium tracking-[-0.02em] text-slate-100">
          {title}
        </h1>
        <p className="mt-1.5 max-w-[560px] text-[11.5px] leading-relaxed text-slate-500">
          {description}
        </p>
      </div>
      {action}
    </div>
  );
}
