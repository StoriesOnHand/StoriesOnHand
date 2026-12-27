import { useState } from 'react';
import { Film } from 'lucide-react';

interface MediaPosterProps {
  src: string;
  alt: string;
  title?: string;
  className?: string;
  gradient?: string;
  fallbackGradient?: string;
}

export function MediaPoster({
  src,
  alt,
  title,
  className = 'w-full h-full object-cover',
  gradient,
  fallbackGradient = 'from-secondary-container/70 via-surface-container to-surface-dim',
}: MediaPosterProps) {
  const [failed, setFailed] = useState(false);
  const resolvedGradient = gradient ?? fallbackGradient;

  if (failed || !src) {
    return (
      <div
        role="img"
        aria-label={alt}
        className={`w-full h-full flex flex-col items-center justify-center gap-2 bg-gradient-to-br ${resolvedGradient} text-on-surface-variant p-4 text-center`}
      >
        <Film className="w-8 h-8 text-primary/70" aria-hidden="true" />
        {title && (
          <span className="font-headline text-sm text-on-surface leading-tight line-clamp-2">
            {title}
          </span>
        )}
      </div>
    );
  }

  return (
    <img
      src={src}
      alt={alt}
      referrerPolicy="no-referrer"
      onError={() => setFailed(true)}
      className={className}
    />
  );
}
