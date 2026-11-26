import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import {
  CAPTION_MARGIN,
  CAPTION_MAX_WIDTH,
  POINTER_SIZE,
  STATUS_MARGIN,
  STATUS_MAX_WIDTH,
  getDimCutout,
  getHighlightRect,
  getLanguageAttributes,
  getPointerPosition,
  localMonitorRect,
  normalizeCaptionSize,
  physicalPointToLocal,
  physicalRectToLocal,
  placeCaption,
  placeStatusBubble,
  type OverlayPhase,
  type OverlayState,
} from "./overlay-model";

const RULE = {
  pointer: 0,
  highlight: 1,
  captionStyle: 2,
  captionGeometry: 3,
  statusStyle: 4,
  statusGeometry: 5,
} as const;

const statusCopy: Record<
  OverlayState["language"],
  { listening: string; thinking: string; waiting: string; done: string; error: string; cancelled: string }
> = {
  urdu: {
    listening: "بات کیجیے، میں سن رہا ہوں",
    thinking: "سوچ رہا ہوں…",
    waiting: "منتظر ہوں…",
    done: "ہو گیا",
    error: "کچھ غلط ہو گیا",
    cancelled: "منسوخ",
  },
  english: {
    listening: "Speak, I'm listening",
    thinking: "Thinking…",
    waiting: "Waiting for you…",
    done: "Done",
    error: "Something went wrong",
    cancelled: "Cancelled",
  },
  romanurdu: {
    listening: "Bolein, main sun raha hoon",
    thinking: "Soch raha hoon…",
    waiting: "Intezar kar raha hoon…",
    done: "Ho gaya",
    error: "Kuch ghalat ho gaya",
    cancelled: "Cancel ho gaya",
  },
};

interface OverlayStyleSheet {
  sheet: CSSStyleSheet;
  setRule: (index: number, rule: string) => void;
}

function createOverlayStyleSheet(): OverlayStyleSheet {
  const sheet = new CSSStyleSheet();
  const applied = new Map<number, string>();
  const setRule = (index: number, rule: string) => {
    if (applied.get(index) === rule) {
      return;
    }
    if (index < sheet.cssRules.length) {
      sheet.deleteRule(index);
    }
    sheet.insertRule(rule, index);
    applied.set(index, rule);
  };

  setRule(
    RULE.pointer,
    ".awaaz-pointer{left:0;top:0;opacity:0;transform:translate3d(0,0,0)}",
  );
  setRule(
    RULE.highlight,
    ".awaaz-highlight{left:0;top:0;width:0;height:0;opacity:0}",
  );
  setRule(RULE.captionStyle, ".awaaz-caption{font-size:18px;max-width:360px}");
  setRule(RULE.captionGeometry, ".awaaz-caption{left:0;top:0;visibility:hidden}");
  setRule(RULE.statusStyle, ".awaaz-status{max-width:260px}");
  setRule(RULE.statusGeometry, ".awaaz-status{left:0;top:0;visibility:hidden}");
  return { sheet, setRule };
}

function PointerIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
      <path
        d="M5.2 3.4 18.1 12l-5.7 1.3-2.5 5.4L5.2 3.4Z"
        fill="currentColor"
        stroke="currentColor"
        strokeLinejoin="round"
        strokeWidth="1.4"
      />
    </svg>
  );
}

function MicIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
      <rect x="9" y="3" width="6" height="11" rx="3" stroke="currentColor" strokeWidth="1.8" />
      <path
        d="M5.8 11.2a6.2 6.2 0 0 0 12.4 0M12 17.4V21M9.5 21h5"
        stroke="currentColor"
        strokeLinecap="round"
        strokeWidth="1.8"
      />
    </svg>
  );
}

function ThinkingIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" focusable="false">
      <circle className="awaaz-thinking__dot" cx="5" cy="12" r="2.2" />
      <circle className="awaaz-thinking__dot" cx="12" cy="12" r="2.2" />
      <circle className="awaaz-thinking__dot" cx="19" cy="12" r="2.2" />
    </svg>
  );
}

function CaptionIcon({ phase }: { phase: OverlayPhase }) {
  if (phase === "done") {
    return (
      <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
        <path d="m5 12.5 4.2 4.2L19 7" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round" strokeWidth="2" />
      </svg>
    );
  }
  if (phase === "error") {
    return (
      <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
        <path d="M12 3 2.8 20h18.4L12 3Z" stroke="currentColor" strokeLinejoin="round" strokeWidth="1.8" />
        <path d="M12 9v5M12 17.2v.1" stroke="currentColor" strokeLinecap="round" strokeWidth="2" />
      </svg>
    );
  }
  if (phase === "cancelled") {
    return (
      <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
        <path d="m6 6 12 12M18 6 6 18" stroke="currentColor" strokeLinecap="round" strokeWidth="2" />
      </svg>
    );
  }
  if (phase === "waiting") {
    return (
      <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
        <circle cx="12" cy="12" r="8.5" stroke="currentColor" strokeWidth="1.8" />
        <path d="M12 7.5V12l3 2" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round" strokeWidth="1.8" />
      </svg>
    );
  }
  return (
    <svg viewBox="0 0 24 24" fill="none" aria-hidden="true" focusable="false">
      <circle cx="12" cy="12" r="5.5" stroke="currentColor" strokeWidth="1.8" />
      <path d="M12 2.5v4M12 17.5v4M2.5 12h4M17.5 12h4" stroke="currentColor" strokeLinecap="round" strokeWidth="1.8" />
    </svg>
  );
}

function captionForPhase(state: OverlayState): string {
  if (state.caption.trim().length > 0) {
    return state.caption;
  }
  const copy = statusCopy[state.language];
  if (state.phase === "done" || state.phase === "error" || state.phase === "cancelled" || state.phase === "waiting") {
    return copy[state.phase];
  }
  return "";
}

export function Overlay() {
  const [state, setState] = useState<OverlayState | null>(null);
  const stateRef = useRef<OverlayState | null>(null);
  const captionRef = useRef<HTMLDivElement>(null);
  const statusRef = useRef<HTMLDivElement>(null);
  const [{ sheet, setRule }] = useState(createOverlayStyleSheet);
  stateRef.current = state;

  useEffect(() => {
    let active = true;
    let stop: (() => void) | undefined;
    void listen<OverlayState>("overlay-state", (event) => {
      if (active) {
        setState(event.payload);
      }
    }).then(
      (unlisten) => {
        if (active) {
          stop = unlisten;
        } else {
          unlisten();
        }
      },
      () => {
        if (active) {
          setState(null);
        }
      },
    );
    return () => {
      active = false;
      stop?.();
    };
  }, []);

  useLayoutEffect(() => {
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    return () => {
      document.adoptedStyleSheets = document.adoptedStyleSheets.filter((item) => item !== sheet);
    };
  }, [sheet]);

  const updateGeometry = useCallback(() => {
    const current = stateRef.current;
    setRule(RULE.pointer, ".awaaz-pointer{left:0;top:0;opacity:0;transform:translate3d(0,0,0)}");
    setRule(RULE.highlight, ".awaaz-highlight{left:0;top:0;width:0;height:0;opacity:0}");
    setRule(RULE.captionStyle, ".awaaz-caption{font-size:18px;max-width:360px}");
    setRule(RULE.captionGeometry, ".awaaz-caption{left:0;top:0;visibility:hidden}");
    setRule(RULE.statusStyle, ".awaaz-status{max-width:260px}");
    setRule(RULE.statusGeometry, ".awaaz-status{left:0;top:0;visibility:hidden}");
    if (current === null) {
      return;
    }

    const viewport = localMonitorRect(current.monitor);
    if (viewport.width <= 0 || viewport.height <= 0) {
      return;
    }
    const cursor = physicalPointToLocal(current.monitor, current.cursor);
    const target = current.target === null ? null : physicalRectToLocal(current.monitor, current.target);
    const pointer = getPointerPosition(viewport, cursor, target);
    setRule(
      RULE.pointer,
      `.awaaz-pointer{left:0;top:0;opacity:1;transform:translate3d(${pointer.x - POINTER_SIZE / 2}px,${pointer.y - POINTER_SIZE / 2}px,0)}`,
    );

    const highlight = getDimCutout(target, current.dim) ?? getHighlightRect(target);
    if (highlight !== null) {
      setRule(
        RULE.highlight,
        `.awaaz-highlight{left:${highlight.left}px;top:${highlight.top}px;width:${highlight.width}px;height:${highlight.height}px;opacity:1}`,
      );
    }

    const fontSize = normalizeCaptionSize(current.captionSize);
    const captionMaxWidth = Math.max(0, Math.min(CAPTION_MAX_WIDTH, viewport.width - CAPTION_MARGIN * 2));
    setRule(
      RULE.captionStyle,
      `.awaaz-caption{font-size:${fontSize}px;max-width:${captionMaxWidth}px}`,
    );
    const caption = captionRef.current;
    if (caption !== null) {
      const measured = caption.getBoundingClientRect();
      const placement = placeCaption(viewport, target, cursor, measured);
      if (placement !== null) {
        setRule(
          RULE.captionGeometry,
          `.awaaz-caption{left:${placement.left}px;top:${placement.top}px;width:${placement.width}px;visibility:visible}`,
        );
      }
    }

    const statusMaxWidth = Math.max(0, Math.min(STATUS_MAX_WIDTH, viewport.width - STATUS_MARGIN * 2));
    setRule(RULE.statusStyle, `.awaaz-status{max-width:${statusMaxWidth}px}`);
    const status = statusRef.current;
    if (status !== null) {
      const measured = status.getBoundingClientRect();
      const placement = placeStatusBubble(viewport, cursor, measured);
      if (placement !== null) {
        setRule(
          RULE.statusGeometry,
          `.awaaz-status{left:${placement.left}px;top:${placement.top}px;width:${placement.width}px;visibility:visible}`,
        );
      }
    }
  }, [setRule]);

  useLayoutEffect(() => {
    updateGeometry();
  }, [state, updateGeometry]);

  useEffect(() => {
    const observer = new ResizeObserver(updateGeometry);
    if (captionRef.current !== null) {
      observer.observe(captionRef.current);
    }
    if (statusRef.current !== null) {
      observer.observe(statusRef.current);
    }
    window.addEventListener("resize", updateGeometry);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", updateGeometry);
    };
  }, [state?.visible, state?.phase, state?.caption, state?.language, state?.captionSize, updateGeometry]);

  const visible = state?.visible === true && state.phase !== "idle";
  const language = getLanguageAttributes(state?.language ?? "english");
  const showStatus = visible && (state.phase === "listening" || state.phase === "thinking");
  const showCaption =
    visible &&
    (state.phase === "guiding" ||
      state.phase === "waiting" ||
      state.phase === "done" ||
      state.phase === "error" ||
      state.phase === "cancelled");
  const caption = state === null ? "" : captionForPhase(state);
  const statusText =
    state !== null && showStatus
      ? state.phase === "listening"
        ? statusCopy[state.language].listening
        : statusCopy[state.language].thinking
      : "";

  return (
    <main
      className="awaaz-overlay"
      lang={language.lang}
      dir={language.dir}
      data-phase={visible ? state.phase : "idle"}
      aria-hidden={!visible}
    >
      {visible && (
        <>
          {state.target !== null && (
            <div className={`awaaz-highlight${state.dim ? " awaaz-highlight--dim" : ""}`}>
              <span className="awaaz-highlight__pulse" />
            </div>
          )}
          <div className={`awaaz-pointer${state.target === null ? " awaaz-pointer--tracking" : ""}`}>
            <PointerIcon />
          </div>
          {showStatus && (
            <div ref={statusRef} className="awaaz-status" role="status">
              <span className={`awaaz-status__orb${state.phase === "listening" ? " awaaz-status__orb--listening" : ""}`}>
                {state.phase === "listening" ? <MicIcon /> : <ThinkingIcon />}
              </span>
              <span className="awaaz-status__label" dir={language.dir}>
                {statusText}
              </span>
            </div>
          )}
          {showCaption && caption.length > 0 && (
            <div
              ref={captionRef}
              className={`awaaz-caption awaaz-caption--${state.phase}`}
              role="status"
              aria-live="polite"
              aria-atomic="true"
            >
              <span className="awaaz-caption__icon">
                <CaptionIcon phase={state.phase} />
              </span>
              <div className="awaaz-caption__body">
                <p className="awaaz-caption__text">{caption}</p>
                {state.step > 0 && (
                  <span className="awaaz-caption__step">
                    {state.step} / {state.totalSteps}
                  </span>
                )}
              </div>
            </div>
          )}
        </>
      )}
    </main>
  );
}

const rootElement = document.getElementById("root");
if (rootElement !== null) {
  createRoot(rootElement).render(<Overlay />);
}

export default Overlay;
