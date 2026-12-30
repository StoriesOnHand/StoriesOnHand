import React, { useMemo, useState } from 'react';
import { calendarMonth } from '../navigation';
import { Calendar as CalendarIcon, ArrowRight, ChevronLeft, ChevronRight } from 'lucide-react';
import { CalendarEvent } from '../types/glassarr';
import { MediaPoster } from './MediaPoster';

interface CalendarViewProps {
  month?: string;
  household?: boolean;
  onChange: (month?: string, household?: boolean) => void;
  events: CalendarEvent[];
  onSelectMedia: (mediaId: string) => void;
  onOpenReleases: () => void;
}

type CalFilter = 'all' | 'series' | 'movies';


export const CalendarView: React.FC<CalendarViewProps> = ({
  events, month, household, onChange,
  onSelectMedia,
  onOpenReleases,
}) => {
  const [filter, setFilter] = useState<CalFilter>('all');
  const [selectedDay, setSelectedDay] = useState<number | null>(null);
  const today = new Date();
  const current = calendarMonth(month);
  const monthDays = Array.from({length:current.days}, (_,i)=>i+1);
  const offset = current.date.getDay();
  const go = (target?:string) => {
    setSelectedDay(null);
    onChange(target,household);
  };
  const matching = useMemo(() => events.filter(ev =>
    filter === 'all' || (filter === 'movies' ? ev.kind === 'movie' : ev.kind !== 'movie')
  ), [events,filter]);
  const filtered = useMemo(() => matching.filter(ev =>
    selectedDay === null || ev.dayNumber === selectedDay
  ),[matching,selectedDay]);
  const eventDays = useMemo(() => new Set(matching.map(e => e.dayNumber)),[matching]);

  const grouped = useMemo(() => {
    const map = new Map<string, CalendarEvent[]>();
    filtered.forEach((ev) => {
      const key = ev.dayGroupLabel;
      const list = map.get(key) ?? [];
      list.push(ev);
      map.set(key, list);
    });
    return Array.from(map.entries());
  }, [filtered]);

  return (
    <div className="calendar-page space-y-5">
      <div className="flex flex-col sm:flex-row sm:items-end justify-between gap-4">
        <div>
          <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
            Release calendar
          </h1>
          <p className="text-sm text-on-surface-variant mt-1">
            Tracked movies, TV episodes and anime premieres
          </p>
        </div>

        <div className="inline-flex items-center p-1 rounded-xl bg-surface-container/70 border border-outline-variant/30 self-start sm:self-auto">
          {(
            [
              { id: 'all', label: 'All' },
              { id: 'series', label: 'TV & Anime' },
              { id: 'movies', label: 'Movies' },
            ] as { id: CalFilter; label: string }[]
          ).map((f) => (
            <button
              key={f.id}
              type="button"
              aria-pressed={filter===f.id}
              onClick={() => setFilter(f.id)}
              className={`px-3.5 py-1.5 rounded-lg text-xs font-medium transition-all ${
                filter === f.id
                  ? 'bg-primary/20 text-primary border border-primary/35'
                  : 'text-on-surface-variant hover:text-on-surface border border-transparent'
              }`}
            >
              {f.label}
            </button>
          ))}
        </div>
      </div>

      <div className="grid grid-cols-1 lg:grid-cols-12 gap-6 items-start">
        {/* Month overview */}
        <div className="lg:col-span-4 rounded-2xl p-4 bg-surface-container/65 border border-outline-variant/35 space-y-2">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2 font-display font-semibold text-base text-on-surface">
              <CalendarIcon className="w-4 h-4 text-primary" />
              {current.date.toLocaleDateString(undefined, {month:'long', year:'numeric'})}
            </div>
            {selectedDay !== null && (
              <button
                type="button"
                onClick={() => setSelectedDay(null)}
                className="text-xs text-primary hover:underline"
              >
                Show all
              </button>
            )}
          </div>

          <div className="flex items-center justify-between text-primary text-sm">
            <button aria-label="Previous month" disabled={current.key==='1000-01'}
              className="rounded-xl p-2 hover:bg-primary/10" onClick={()=>go(calendarMonth(month,-1).key)}><ChevronLeft size={20}/></button>
            <button className="rounded-xl px-4 py-2 hover:bg-primary/10" onClick={()=>go()}>Today</button>
            <button aria-label="Next month" disabled={current.key==='9999-11'}
              className="rounded-xl p-2 hover:bg-primary/10" onClick={()=>go(calendarMonth(month,1).key)}><ChevronRight size={20}/></button>
          </div>
          {household !== undefined && <label className="flex items-center gap-2 text-sm">
            <input type="checkbox" checked={household} onChange={e=>onChange(month,e.target.checked)}/>
            Include household requests
          </label>}
          <div className="grid grid-cols-7 gap-1 text-center text-[11px] font-mono text-on-surface-variant">
            {['Su', 'Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa'].map((d) => (
              <div key={d} className="py-1">
                {d}
              </div>
            ))}
            {Array.from({ length: offset }).map((_, i) => (
              <div key={`empty-${i}`} />
            ))}
            {monthDays.map((day) => {
              const hasEvent = eventDays.has(day);
              const isToday = current.key === calendarMonth().key && day === today.getDate();
              const isSelected = selectedDay === day;
              return (
                <button
                  key={day}
                  aria-pressed={isSelected}
                  aria-current={isToday?'date':undefined}
                  type="button"
                  onClick={() => setSelectedDay(isSelected ? null : day)}
                  className={`relative h-9 rounded-xl text-xs font-mono flex flex-col items-center justify-center transition-all ${
                    isSelected
                      ? 'bg-primary text-[#07131C] font-bold'
                      : isToday
                      ? 'bg-primary/20 border border-primary/45 text-primary font-semibold'
                      : hasEvent
                      ? 'bg-surface-container-highest/70 text-on-surface hover:border hover:border-primary/40'
                      : 'text-on-surface-variant/70 hover:bg-surface-container-high/50'
                  }`}
                >
                  <span>{day}</span>
                  {hasEvent && !isSelected && (
                    <span className="w-1 h-1 rounded-full bg-tertiary mt-0.5" />
                  )}
                </button>
              );
            })}
          </div>
        </div>

        {/* Upcoming Agenda Feed */}
        <div className="lg:col-span-8 min-w-0 space-y-5">
          {grouped.length === 0 ? (
            <div className="rounded-3xl p-12 text-center bg-surface-container/60 border border-outline-variant/30 text-sm text-on-surface-variant">
              No releases for this {selectedDay === null ? 'month' : 'day'}.
              {selectedDay!==null&&<button className="block mx-auto mt-3 text-primary" onClick={()=>setSelectedDay(null)}>View the whole month</button>}
            </div>
          ) : (
            grouped.map(([dayLabel, dayEvents]) => (
              <div key={dayLabel} className="space-y-2.5">
                <div className="flex items-center gap-2 px-1">
                  <span className="font-display font-semibold text-sm text-on-surface">
                    {dayLabel}
                  </span>
                  {dayEvents[0]?.dayTag && (
                    <span className="px-2 py-0.5 rounded-md bg-primary/20 text-primary text-[10px] font-mono uppercase">
                      {dayEvents[0].dayTag}
                    </span>
                  )}
                </div>

                <div className="space-y-2.5">
                  {dayEvents.map((ev) => (
                    <div
                      key={ev.id}
                      className="agenda-item"
                    >
                      <div className="flex items-center gap-3.5 min-w-0">
                        <button
                          type="button"
                          onClick={() => onSelectMedia(ev.mediaId)}
                          className="w-11 h-16 rounded-xl overflow-hidden border border-outline-variant/35 shrink-0"
                        >
                          <MediaPoster
                            src={ev.posterUrl}
                            alt={ev.title}
                            className="w-full h-full object-cover"
                          />
                        </button>
                        <div className="min-w-0 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <button
                              type="button"
                              onClick={() => onSelectMedia(ev.mediaId)}
                              className="font-display text-left break-words font-semibold text-base text-on-surface hover:text-primary transition-colors"
                            >
                              {ev.title}
                            </button>
                            <span
                              className={`px-2 py-0.5 rounded-md text-[11px] font-mono ${
                                ev.badgeTone === 'warning'
                                  ? 'bg-warning/20 text-warning'
                                  : ev.badgeTone === 'tertiary'
                                  ? 'bg-tertiary/20 text-tertiary'
                                  : 'bg-primary/20 text-primary'
                              }`}
                            >
                              {ev.badgeText}
                            </span>
                          </div>
                          {ev.metaText!==ev.badgeText&&<div className="text-sm text-on-surface-variant">{ev.metaText}</div>}
                        </div>
                      </div>

                      <div className="flex items-center gap-2 shrink-0">
                        <span
                          className={`px-2.5 py-1 rounded-lg text-[11px] font-mono ${
                            ev.statusTone === 'success'
                              ? 'bg-success/15 text-success'
                              : ev.statusTone === 'primary'
                              ? 'bg-primary/15 text-primary'
                              : ev.statusTone === 'tertiary'
                              ? 'bg-tertiary/15 text-tertiary'
                              : 'bg-surface-container-highest text-on-surface-variant'
                          }`}
                        >
                          {ev.statusText}
                        </span>
                        <button
                          type="button"
                          onClick={() =>
                            ev.actionType === 'releases'
                              ? onOpenReleases()
                              : onSelectMedia(ev.mediaId)
                          }
                          className="p-2 rounded-xl bg-surface-container-highest/70 border border-outline-variant/35 text-on-surface-variant hover:text-primary hover:border-primary/40 transition-colors"
                          title={ev.actionType === 'releases' ? 'Check releases' : 'Open details'}
                        >
                          <ArrowRight className="w-4 h-4" />
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
