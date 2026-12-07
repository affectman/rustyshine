import { useRef } from "react";

/** Rustylight's segmented control: a field-coloured track with the choice as a pill.
    One focus stop; arrow keys move the choice, as in the client. */
export function Segmented<T extends string>({
  label,
  value,
  options,
  onChange,
  className,
}: {
  label: string;
  value: T;
  options: readonly (readonly [T, string])[];
  onChange: (value: T) => void;
  className?: string;
}) {
  const group = useRef<HTMLDivElement>(null);
  const index = Math.max(
    0,
    options.findIndex(([id]) => id === value),
  );
  const move = (step: number) => {
    const next = options[(index + step + options.length) % options.length];
    onChange(next[0]);
    requestAnimationFrame(() =>
      group.current
        ?.querySelector<HTMLButtonElement>(`[data-value="${CSS.escape(next[0])}"]`)
        ?.focus(),
    );
  };
  return (
    <div
      ref={group}
      role="radiogroup"
      aria-label={label}
      className={className ? `segmented ${className}` : "segmented"}
      onKeyDown={(event) => {
        if (event.key === "ArrowRight" || event.key === "ArrowDown") {
          event.preventDefault();
          move(1);
        } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
          event.preventDefault();
          move(-1);
        }
      }}
    >
      {options.map(([id, text]) => (
        <button
          key={id}
          type="button"
          role="radio"
          data-value={id}
          aria-checked={id === value}
          tabIndex={id === value ? 0 : -1}
          onClick={() => onChange(id)}
        >
          {text}
        </button>
      ))}
    </div>
  );
}
