import { useLayoutEffect, useRef, type ReactNode } from 'react';

export function FocusDialog({label, children, dismiss}:{
  label:string; children:ReactNode; dismiss:()=>void;
}) {
  const ref=useRef<HTMLDialogElement>(null);
  useLayoutEffect(()=>{
    const dialog=ref.current!;
    dialog.showModal();
    return ()=>dialog.close();
  },[]);
  return <dialog ref={ref} aria-label={label}
    onCancel={event=>{event.preventDefault();dismiss()}}
    className="fixed inset-0 m-0 h-dvh max-h-none w-full max-w-none border-0 bg-transparent p-0 text-inherit backdrop:bg-transparent">
    {children}
  </dialog>;
}
