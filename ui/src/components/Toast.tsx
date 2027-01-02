import { CheckCircle2, Info, AlertTriangle, X } from 'lucide-react';
import { ToastMessage } from '../types/glassarr';

interface ToastContainerProps {
  toasts: ToastMessage[];
  onDismiss: (id: number) => void;
}

export function ToastContainer({ toasts, onDismiss }: ToastContainerProps) {
  if (toasts.length === 0) return null;

  return (
    <div
      aria-live="polite"
      className="fixed bottom-20 lg:bottom-6 right-4 lg:right-6 z-50 flex flex-col gap-2 max-w-sm w-[calc(100vw-2rem)] pointer-events-none"
    >
      {toasts.map((toast) => {
        const icon =
          toast.tone === 'success' ? (
            <CheckCircle2 className="w-4 h-4 text-success shrink-0" aria-hidden="true" />
          ) : toast.tone === 'warning' ? (
            <AlertTriangle className="w-4 h-4 text-warning shrink-0" aria-hidden="true" />
          ) : (
            <Info className="w-4 h-4 text-primary shrink-0" aria-hidden="true" />
          );

        const borderClass =
          toast.tone === 'success'
            ? 'border-success/40'
            : toast.tone === 'warning'
              ? 'border-warning/40'
              : 'border-primary/40';

        return (
          <div
            key={toast.id}
            className={`pointer-events-auto flex items-center justify-between gap-3 px-4 py-3 rounded-xl bg-surface-container-high/90 backdrop-blur-2xl border ${borderClass} text-on-surface shadow-lg`}
          >
            <div className="flex items-center gap-2.5 min-w-0">
              {icon}
              <span className="font-body text-sm text-on-surface truncate">
                {toast.message}
              </span>
            </div>
            {toast.undo&&<button className="text-primary" onClick={()=>{onDismiss(toast.id);toast.undo?.()}}>Undo</button>}
            <button
              type="button"
              onClick={() => onDismiss(toast.id)}
              aria-label="Dismiss notification"
              className="text-on-surface-variant hover:text-on-surface transition-colors p-0.5 shrink-0"
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        );
      })}
    </div>
  );
}
