import type { CSSProperties } from "react";

interface VolumeSliderProps {
  label: string;
  value: number;
  onChange: (value: number) => void;
  disabled?: boolean;
  hint?: string;
}

export function VolumeSlider({
  label,
  value,
  onChange,
  disabled = false,
  hint,
}: VolumeSliderProps) {
  const safeValue = Math.max(0, Math.min(100, Math.round(value)));
  return (
    <label className={`block ${disabled ? "opacity-45" : ""}`}>
      <span className="mb-2 flex items-center justify-between gap-3">
        <span className="text-[13px] text-[#e5e7eb]">{label}</span>
        <span className="tabular-nums text-[12px] text-[#8be9ff]">{safeValue}%</span>
      </span>
      <input
        type="range"
        min={0}
        max={100}
        step={1}
        value={safeValue}
        disabled={disabled}
        onChange={(event) => onChange(Number(event.target.value))}
        className="volume-slider"
        style={{ "--value": `${safeValue}%` } as CSSProperties}
      />
      {hint && <span className="mt-1.5 block text-[11.5px] text-[#9ca3af]">{hint}</span>}
    </label>
  );
}
