export function SwitchControl({
  on,
  disabled,
  label,
  id,
  ariaDescribedBy,
  ariaInvalid,
  onChange,
}: {
  on: boolean;
  disabled?: boolean;
  label: string;
  id?: string;
  ariaDescribedBy?: string;
  ariaInvalid?: boolean;
  onChange: () => void;
}) {
  return (
    <button
      id={id}
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      aria-describedby={ariaDescribedBy}
      aria-invalid={ariaInvalid}
      title={label}
      disabled={disabled}
      className={`switch ${on ? "on" : ""}`}
      onClick={(e) => {
        e.stopPropagation();
        onChange();
      }}
    >
      <span />
    </button>
  );
}
