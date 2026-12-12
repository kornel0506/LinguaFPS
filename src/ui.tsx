import { Gamepad2 } from 'lucide-react';
import { Slot } from '@radix-ui/react-slot';
import { cva, type VariantProps } from 'class-variance-authority';
import type { ButtonHTMLAttributes, ReactNode } from 'react';

const buttonStyle = cva('button', {
  variants: { variant: { primary: 'primary', subtle: 'subtle', ghost: 'ghost', danger: 'danger' }, compact: { true: 'compact' } },
  defaultVariants: { variant: 'subtle' }
});
export function Button({ variant, compact, asChild, className, ...props }: ButtonHTMLAttributes<HTMLButtonElement> & VariantProps<typeof buttonStyle> & {asChild?: boolean}) {
  const Element = asChild ? Slot : 'button';
  return <Element className={buttonStyle({ variant, compact, className })} {...props} />;
}
export function Card({ title, action, className = '', children }: {title: string; action?: ReactNode; className?: string; children: ReactNode}) {
  return <section className={'card ' + className}><header><h2>{title}</h2>{action}</header>{children}</section>;
}
export function GameIcon({icon}: {icon?: string | null}) {
  return <span className="tile-icon">{icon ? <img src={icon} className="profile-icon" alt="" /> : <Gamepad2 size={17}/>}</span>;
}
export function Empty({ children }: { children: ReactNode }) { return <div className="empty">{children}</div>; }
export function Field({ label, children }: { label: string; children: ReactNode }) { return <label className="field"><span>{label}</span>{children}</label>; }
export function Check({ label, value, change, disabled }: { label: string; value: boolean; change: (value: boolean) => void; disabled?: boolean }) {
  return <label className="check"><input type="checkbox" checked={value} disabled={disabled} onChange={event => change(event.target.checked)} /><span>{label}</span></label>;
}
export function NumberField({ label, value, min, max, step = 1, change }: {label: string; value: number; min: number; max: number; step?: number; change: (value: number) => void}) {
  return <Field label={label}><input type="number" value={value} min={min} max={max} step={step}
    onChange={event => { if (event.target.value !== '') change(Number(event.target.value)); }} /></Field>;
}
export function Status({ active, children }: { active: boolean; children: ReactNode }) {
  return <span className={'status ' + (active ? 'active' : '')}><i />{children}</span>;
}
export function Stat({ label, value, detail }: { label: string; value: ReactNode; detail?: string }) {
  return <div className="stat"><span>{label}</span><strong>{value}</strong>{detail && <small>{detail}</small>}</div>;
}
