import React, { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, ChevronUp, Clock, Copy, ShieldAlert, SlidersHorizontal, Square, VolumeX, X } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { AssistantStatusPayload, InteractionMode } from "../types";

interface FloatingPillProps {
  status: AssistantStatusPayload;
  audioLevel: React.RefObject<number>;
  observationPaused: boolean;
  stablePanelMode: boolean;
  switchScanEnabled: boolean;
  scanIntervalMs: number;
  voiceLanguage: "auto" | "en" | "hi" | "te" | "kn";
  onVoiceLanguageChange: (lang: "auto" | "en" | "hi" | "te" | "kn") => Promise<void>;
  onSubmit: (text: string) => Promise<void>;
  onSteer: (text: string) => Promise<void>;
  onModeChange: (mode: InteractionMode) => Promise<void>;
  onStop: () => Promise<void>;
  onPause: () => Promise<void>;
  onResume: () => Promise<void>;
  onConfirm: (token: string, approved: boolean) => Promise<void>;
  onRenewConfirmation: (token: string) => Promise<void>;
  onToggleObservationPause: (paused: boolean) => Promise<void>;
  onStartVoice: () => Promise<void>;
  onStopVoice: () => Promise<void>;
  onStopSpeaking: () => Promise<void>;
  onOpenMain: () => Promise<void>;
  onOpenModels: () => Promise<void>;
  onDock: (pos: "top-left" | "top-center" | "top-right") => Promise<void>;
  onHideBar: () => Promise<void>;
  onQuit: () => Promise<void>;
}

type Vec3 = [number, number, number];
type RGB = [number, number, number];
type FaceId = "front" | "back" | "left" | "right" | "top" | "bottom";

interface VoxelQuad {
  pts: [Vec3, Vec3, Vec3, Vec3];
  color: string;
  depth: number;
}

interface PixelParticle {
  x: number;
  y: number;
  vy: number;
  life: number;
  maxLife: number;
  size: number;
  color: string;
}

// Per-face directional shading (authentic crisp Minecraft sun/ambient look)
function shade(rgb: RGB, mult: number): string {
  const r = Math.max(0, Math.min(255, Math.round(rgb[0] * mult)));
  const g = Math.max(0, Math.min(255, Math.round(rgb[1] * mult)));
  const b = Math.max(0, Math.min(255, Math.round(rgb[2] * mult)));
  return `rgb(${r},${g},${b})`;
}

// Classic Minecraft-inspired voxel palette (crisp, bright, unmistakable silhouette)
const PAL = {
  hairDark: [62, 42, 29] as RGB,
  hairMid: [86, 58, 39] as RGB,
  skin: [224, 174, 140] as RGB,
  skinShadow: [196, 144, 112] as RGB,
  eyeWhite: [248, 250, 255] as RGB,
  eyePupil: [56, 78, 178] as RGB,
  eyeGlow: [74, 240, 255] as RGB,
  eyeListen: [255, 110, 150] as RGB,
  mouth: [122, 74, 52] as RGB,
  rim: [13, 50, 84] as RGB,
  deep: [9, 108, 153] as RGB,
  aqua: [21, 202, 221] as RGB,
  facet: [95, 246, 247] as RGB,
  glint: [218, 255, 255] as RGB,
  pants: [58, 68, 148] as RGB,
  pantsDark: [44, 52, 122] as RGB,
  bootSole: [17, 42, 71] as RGB,
  // Authentic pixelated Minecraft Diamond Sword colors
  hiltDark: [78, 52, 24] as RGB,
  hiltMid: [118, 82, 42] as RGB,
  guardDark: [22, 138, 134] as RGB,
  guardLit: [52, 208, 198] as RGB,
  bladeEdge: [28, 168, 164] as RGB,
  bladeMid: [66, 232, 224] as RGB,
  bladeCore: [192, 255, 252] as RGB,
};

// Pixelated 3D Minecraft Diamond Sword grid (14x14 diagonal voxel blade in hand!)
const DIAMOND_SWORD_PIXELS: Array<[number, number, RGB]> = [
  // Pommel & leather hilt
  [1, 12, PAL.guardDark], [0, 12, PAL.guardLit], [1, 13, PAL.guardDark],
  [2, 11, PAL.hiltMid], [3, 10, PAL.hiltDark], [4, 9, PAL.hiltMid],
  // Crossguard
  [2, 8, PAL.guardLit], [3, 8, PAL.guardDark], [3, 7, PAL.guardLit],
  [4, 8, PAL.guardLit], [5, 9, PAL.guardDark], [5, 10, PAL.guardLit], [6, 10, PAL.guardDark],
  // Diagonal diamond blade (dark outer edge + turquoise mid + luminous core!)
  [5, 7, PAL.bladeEdge], [5, 6, PAL.bladeMid], [6, 7, PAL.bladeMid], [6, 6, PAL.bladeCore],
  [6, 5, PAL.bladeEdge], [7, 6, PAL.bladeEdge], [7, 5, PAL.bladeCore],
  [7, 4, PAL.bladeMid], [8, 5, PAL.bladeMid], [8, 4, PAL.bladeCore],
  [8, 3, PAL.bladeEdge], [9, 4, PAL.bladeEdge], [9, 3, PAL.bladeCore],
  [9, 2, PAL.bladeMid], [10, 3, PAL.bladeMid], [10, 2, PAL.bladeCore],
  [10, 1, PAL.bladeEdge], [11, 2, PAL.bladeEdge], [11, 1, PAL.bladeCore],
  [11, 0, PAL.bladeMid], [12, 1, PAL.bladeMid], [12, 0, PAL.bladeCore],
].map(([gx, gy, c]) => [gx as number, gy as number, c as RGB]);

function rotateX(p: Vec3, a: number): Vec3 {
  const c = Math.cos(a);
  const s = Math.sin(a);
  return [p[0], p[1] * c - p[2] * s, p[1] * s + p[2] * c];
}

function rotateY(p: Vec3, a: number): Vec3 {
  const c = Math.cos(a);
  const s = Math.sin(a);
  return [p[0] * c + p[2] * s, p[1], -p[0] * s + p[2] * c];
}

// Deterministic pixel hash for crisp Minecraft noise shading
function pixHash(u: number, v: number, seed: number): number {
  const n = Math.sin(u * 127.1 + v * 311.7 + seed * 74.7) * 43758.5453;
  return n - Math.floor(n);
}

// Build a pixelated 3D box partitioned into sharp sub-grid quads on each visible face.
// Using local pivot transforms gives smooth Minecraft shoulder/hip/neck articulation!
// Project each shared grid vertex once, retaining camera depth for sorting.
function project(p: Vec3): Vec3 {
  const scale = (3.1 * 84) / Math.max(18, 84 - p[2]);
  return [180 * 0.46 + p[0] * scale, 160 * 0.56 + p[1] * scale, p[2]];
}

function pushBox(
  out: VoxelQuad[],
  w: number,
  h: number,
  d: number,
  localOffset: Vec3,
  jointPitch: number,
  jointYaw: number,
  jointOrigin: Vec3,
  bodyYaw: number,
  bodyPitch: number,
  bodyBobY: number,
  faceGridColor: (face: FaceId, u: number, v: number, gw: number, gh: number) => RGB,
  gridUnit = 1,
) {
  const x0 = -w / 2;
  const x1 = w / 2;
  const y0 = -h / 2;
  const y1 = h / 2;
  const z0 = -d / 2;
  const z1 = d / 2;

  // All vertices on the same limb share this rotation and pivot.
  const rotate = (p: Vec3) => {
    if (jointYaw) p = rotateY(p, jointYaw);
    if (jointPitch) p = rotateX(p, jointPitch);
    return rotateX(rotateY(p, bodyYaw), bodyPitch);
  };
  const xAxis = rotate([1, 0, 0]);
  const yAxis = rotate([0, 1, 0]);
  const zAxis = rotate([0, 0, 1]);
  const origin = rotateX(rotateY([
    jointOrigin[0], jointOrigin[1] + bodyBobY, jointOrigin[2],
  ], bodyYaw), bodyPitch);
  const xform = (pt: Vec3): Vec3 => {
    const x = pt[0] + localOffset[0];
    const y = pt[1] + localOffset[1];
    const z = pt[2] + localOffset[2];
    return [
      origin[0] + x * xAxis[0] + y * yAxis[0] + z * zAxis[0],
      origin[1] + x * xAxis[1] + y * yAxis[1] + z * zAxis[1],
      origin[2] + x * xAxis[2] + y * yAxis[2] + z * zAxis[2],
    ];
  };

  const faces: Array<{
    id: FaceId;
    facing: number;
    shade: number;
    gw: number;
    gh: number;
    corner: (u: number, v: number) => Vec3;
  }> = [
    {
      id: "front",
      facing: zAxis[2],
      shade: 1.0,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x0 + u * w, y0 + v * h, z1],
    },
    {
      id: "back",
      facing: -zAxis[2],
      shade: 0.72,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x1 - u * w, y0 + v * h, z0],
    },
    {
      id: "right",
      facing: xAxis[2],
      shade: 0.86,
      gw: Math.max(1, Math.round(d / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x1, y0 + v * h, z1 - u * d],
    },
    {
      id: "left",
      facing: -xAxis[2],
      shade: 0.78,
      gw: Math.max(1, Math.round(d / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x0, y0 + v * h, z0 + u * d],
    },
    {
      id: "top",
      facing: -yAxis[2],
      shade: 1.12,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(d / gridUnit)),
      corner: (u, v) => [x0 + u * w, y0, z0 + v * d],
    },
    {
      id: "bottom",
      facing: yAxis[2],
      shade: 0.56,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(d / gridUnit)),
      corner: (u, v) => [x0 + u * w, y1, z1 - v * d],
    },
  ];

  for (const f of faces) {
    if (f.facing <= 0) continue;
    const row = (y: number) => {
      const points: Vec3[] = [];
      for (let x = 0; x <= f.gw; x++) {
        points.push(project(xform(f.corner(x / f.gw, y / f.gh))));
      }
      return points;
    };
    let upper = row(0);
    for (let vy = 0; vy < f.gh; vy++) {
      const lower = row(vy + 1);
      for (let ux = 0; ux < f.gw; ux++) {
        const p0 = upper[ux], p1 = upper[ux + 1];
        const p2 = lower[ux + 1], p3 = lower[ux];
        const depth = (p0[2] + p1[2] + p2[2] + p3[2]) * 0.25;
        const rgb = faceGridColor(f.id, ux, vy, f.gw, f.gh);
        const col = shade(rgb, f.shade);
        out.push({ pts: [p0, p1, p2, p3], color: col, depth });
      }
      upper = lower;
    }
  }
}

export const FloatingPill: React.FC<FloatingPillProps> = ({
  status,
  audioLevel,
  stablePanelMode,
  switchScanEnabled,
  scanIntervalMs,
  observationPaused,
  voiceLanguage,
  onVoiceLanguageChange,
  onModeChange,
  onToggleObservationPause,
  onDock,
  onHideBar,
  onQuit,
  onSubmit,
  onSteer,
  onStop,
  onConfirm,
  onRenewConfirmation,
  onStartVoice,
  onStopVoice,
  onStopSpeaking,
  onOpenMain,
}) => {
  const panelRef = useRef<HTMLDivElement>(null);
  const [quickOpen, setQuickOpen] = useState(false);
  const [dismissedReply, setDismissedReply] = useState("");
  const [replyExpanded, setReplyExpanded] = useState(false);
  const [copiedReply, setCopiedReply] = useState(false);
  const [confirmExpanded, setConfirmExpanded] = useState(false);
  const showPanel = stablePanelMode || switchScanEnabled || quickOpen;
  const [input, setInput] = useState("");
  const [submissionFailed, setSubmissionFailed] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const denyBtnRef = useRef<HTMLButtonElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const energyRef = useRef(0);
  const wakeRenderer = useRef(() => {});
  const saluteAt = useRef(-Infinity);
  const isListeningRef = useRef(false);
  const isBusyRef = useRef(false);
  const pointerYawRef = useRef(0);
  const pointerPitchRef = useRef(0);
  const smoothHeadYawRef = useRef(0);
  const smoothHeadPitchRef = useRef(0);
  const tapGestureRef = useRef<{
    active: boolean;
    startX: number;
    startY: number;
    dragged: boolean;
  }>({ active: false, startX: 0, startY: 0, dragged: false });
  const voiceToggleBusyRef = useRef(false);

  // Global OS cursor head-tracking across the entire desktop ("it must see everything!")
  useEffect(() => {
    const unlistenPromise = listen<[number, number]>("neuronest://cursor-pos", (ev) => {
      const [nx, ny] = ev.payload;
      pointerYawRef.current = Math.max(-1, Math.min(1, nx));
      pointerPitchRef.current = Math.max(-1, Math.min(1, ny));
    });
    return () => {
      unlistenPromise.then((fn) => fn()).catch(() => {});
    };
  }, []);

  const isBusy =
    status.state === "thinking" ||
    status.state === "planning" ||
    status.state === "executing" ||
    status.state === "recovering" ||
    status.state === "speaking" ||
    status.state === "transcribing";

  useEffect(() => {
    isBusyRef.current = isBusy;
    isListeningRef.current = Boolean(status.mic_active);
    if (status.state === "completed") saluteAt.current = performance.now();
    wakeRenderer.current();
  }, [status.mic_active, status.state, isBusy]);

  // F37: Confirmation dialog focuses Deny first when a safety confirmation token is active
  useEffect(() => {
    if (status.pending_confirmation) {
      const timer = window.setTimeout(() => denyBtnRef.current?.focus(), 40);
      return () => window.clearTimeout(timer);
    }
  }, [status.pending_confirmation?.token]);

  // Scan only while the user is in this window. Never move focus automatically
  // to a confirmation action or away from an in-progress command.
  useEffect(() => {
    if (!switchScanEnabled || status.pending_confirmation) return;
    const timer = window.setInterval(() => {
      if (!document.hasFocus() || document.activeElement === inputRef.current) return;
      const buttons = Array.from(panelRef.current?.querySelectorAll("button:enabled") ?? []);
      const index = buttons.findIndex((el) => el === document.activeElement);
      const next = buttons[(index + 1) % buttons.length];
      if (next instanceof HTMLButtonElement) next.focus();
    }, Math.max(500, scanIntervalMs));
    return () => window.clearInterval(timer);
  }, [switchScanEnabled, scanIntervalMs, status.pending_confirmation]);

  const isSteerableTaskActive =
    status.state === "thinking" ||
    status.state === "planning" ||
    status.state === "executing" ||
    status.state === "recovering" ||
    status.state === "paused" ||
    status.state === "waiting_for_app";

  const isStoppableState =
    isSteerableTaskActive ||
    status.state === "listening" ||
    status.state === "transcribing" ||
    status.state === "speaking" ||
    status.state === "waiting_confirmation" ||
    status.state === "waiting_answer" ||
    status.state === "model_loading" ||
    status.state === "model_downloading" ||
    Boolean(status.mic_active) ||
    Boolean(status.tts_active);

  const replyText = (status.reply ?? "").trim();
  const hasVisibleReply = Boolean(replyText && replyText !== dismissedReply && !status.pending_confirmation);

  const hasConfirm = Boolean(status.pending_confirmation);
  // Compact transparent window centered right below the laptop camera, expanding smoothly for
  // in-place selectable replies (`G010`), quick controls (`G018`, `G050`), or confirmations (`G121`).
  useEffect(() => {
    const wide = hasConfirm || showPanel || hasVisibleReply;
    const height = hasConfirm
      ? confirmExpanded ? 410 : 324
      : showPanel
      ? 340
      : hasVisibleReply
      ? replyExpanded ? 340 : 254
      : 168;
    invoke("resize_assistant_window", {
      width: wide ? 440 : 196,
      height,
    }).catch(() => {});
  }, [hasConfirm, confirmExpanded, showPanel, hasVisibleReply, replyExpanded]);

  // Real-time 60 FPS 3D Pixelated Living Minecraft Character Renderer
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const cssW = 180;
    const cssH = 160;
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    canvas.width = Math.round(cssW * dpr);
    canvas.height = Math.round(cssH * dpr);

    let rafId = 0;
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    let last = 0;
    let due = 0;
    let t = 0;
    let stride = 0;
    let breath = 0;
    let activity = 0;
    let attention = 0;
    let nextBlink = 2.4;
    let blinkEnd = 0;
    const particles: PixelParticle[] = [];
    let lastParticle = 0;

    const render = (now: number) => {
      rafId = 0;
      if (document.hidden) return;
      const still = reduced.matches;
      if (!still) rafId = window.requestAnimationFrame(render);
      if (now + 1 < due) return;
      const busy = isBusyRef.current;
      const listening = isListeningRef.current;
      const dt = still || !last ? 0 : Math.min(0.08, (now - last) / 1000);
      last = now;
      t += dt;
      const age = (now - saluteAt.current) / 1000;
      const salute = still || busy || listening || age < 0 || age >= 0.95
        ? 0 : Math.sin(Math.PI * age / 0.95) ** 2;
      const yaw = still ? 0 : pointerYawRef.current * 0.72;
      const pitch = still ? 0 : pointerPitchRef.current * 0.42;
      const dx = yaw - smoothHeadYawRef.current;
      const dy = pitch - smoothHeadPitchRef.current;
      const active = busy || listening || salute > 0 || activity > 0.02 ||
        Math.abs(dx) + Math.abs(dy) > 0.01;
      const interval = 1000 / (active ? 60 : 24);
      due = (now - due > interval ? now : due) + interval;
      const ease = still ? 1 : 1 - Math.exp(-12 * dt);
      smoothHeadYawRef.current += dx * ease;
      smoothHeadPitchRef.current += dy * ease;
      activity += (Number(busy) - activity) * ease;
      attention += (Number(listening) - attention) * ease;
      const level = listening && !still ? audioLevel.current : 0;
      const target = Math.min(1, Math.max(level * 1.45, activity * 0.85));
      energyRef.current += (target - energyRef.current) * ease;
      const e = energyRef.current;
      stride += dt * (2.1 + activity * 5.7);
      breath += dt * (2.6 + e * 3.8);

      // Natural blinking cycle
      if (t >= nextBlink) {
        blinkEnd = t + 0.13;
        nextBlink = t + 2.6 + (Math.sin(t * 7.3) * 0.5 + 0.5) * 2.8;
      }
      const blinking = !still && t < blinkEnd;

      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, cssW, cssH);
      ctx.imageSmoothingEnabled = false;

      // Living character pose: torso subtly leans toward the cursor while head locks on tightly!
      // Note canvas +Y is downward: negative rotateX tilts top/front DOWN toward +Y cursor!
      const bob = Math.sin(breath) * (0.45 + e * 0.65) - activity * 0.8 - salute * 1.6;
      const bodyYaw = -0.18 + smoothHeadYawRef.current * 0.24 + Math.sin(t * 0.7) * 0.08;
      const bodyPitch = -0.10;
      const headYaw = smoothHeadYawRef.current * 0.92;
      const headPitch = -smoothHeadPitchRef.current * 0.9 + attention * 0.12 - salute * 0.15;
      const swing = Math.sin(stride);
      const swingAmp = 0.11 + activity * 0.26 + e * 0.22;
      const armLeftPitch = -swing * swingAmp - salute * 0.32;
      const armRightPitch = 0.36 + swing * (0.14 + activity * 0.41)
        + attention * 0.3 + salute * 1.05;
      const legLeftPitch = swing * swingAmp * 0.55;
      const legRightPitch = -legLeftPitch;

      // Soft grounded 3D contact shadow under boots (+ pixel voice ring when mic is active!)
      const shadowScale = 1 - Math.max(-1, Math.min(1, bob)) * 0.08;
      ctx.save();
      ctx.fillStyle = listening ? "rgba(255, 86, 146, 0.34)" : "rgba(8, 12, 24, 0.30)";
      ctx.beginPath();
      ctx.ellipse(cssW * 0.46, cssH * 0.89, 24 * shadowScale, 7.5 * shadowScale, 0, 0, Math.PI * 2);
      ctx.fill();
      if (listening) {
        const pulse = 0.5 + 0.5 * Math.sin(t * 5.2);
        const lvl = Math.min(1, level * 2.2);
        ctx.strokeStyle = `rgba(74, 240, 255, ${(0.45 + pulse * 0.35).toFixed(2)})`;
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.ellipse(
          cssW * 0.46,
          cssH * 0.89,
          (27 + pulse * 5 + lvl * 6) * shadowScale,
          (9 + pulse * 2 + lvl * 2.5) * shadowScale,
          0,
          0,
          Math.PI * 2,
        );
        ctx.stroke();
      }
      ctx.restore();

      const quads: VoxelQuad[] = [];
      const eyeRgb = listening ? PAL.eyeListen : busy ? PAL.eyeGlow : PAL.eyePupil;

      // 1. HEAD (8 x 8 x 8 voxels — sharp 1-unit Minecraft face texture!)
      pushBox(
        quads,
        8,
        8,
        8,
        [0, -4, 0],
        headPitch,
        headYaw,
        [0, -6.2, 0],
        bodyYaw,
        bodyPitch,
        bob,
        (face, u, v, gw, gh) => {
          const jitter = pixHash(u, v, face === "front" ? 1 : 2) > 0.55 ? 0.94 : 1.0;
          const tint = (c: RGB): RGB => [
            Math.round(c[0] * jitter),
            Math.round(c[1] * jitter),
            Math.round(c[2] * jitter),
          ];
          if (face === "top") return tint(u % 2 === 0 ? PAL.hairDark : PAL.hairMid);
          if (face === "back") return tint(v < 5 ? PAL.hairDark : PAL.hairMid);
          if (face === "left" || face === "right") {
            if (v <= 2 || (v === 3 && (u === 0 || u === gw - 1 || (face === "left" ? u < 5 : u >= 3)))) {
              return tint(v === 0 ? PAL.hairDark : PAL.hairMid);
            }
            return tint(PAL.skin);
          }
          if (face === "bottom") return tint(PAL.skinShadow);
          // FRONT face: iconic Minecraft bangs, blinking eyes, nose, smile!
          if (v <= 1 || (v === 2 && (u === 0 || u === gw - 1))) {
            return tint(v === 0 ? PAL.hairDark : PAL.hairMid);
          }
          if (v === 4) {
            if (blinking && (u === 1 || u === 2 || u === 5 || u === 6)) {
              return PAL.skinShadow;
            }
            if (u === 1 || u === 6) return PAL.eyeWhite;
            if (u === 2 || u === 5) return eyeRgb;
          }
          if (v === 5 && (u === 3 || u === 4)) return PAL.skinShadow;
          if (v === 6 && u >= 2 && u <= 5) {
            return u === 3 || u === 4 ? PAL.mouth : PAL.skinShadow;
          }
          return tint(PAL.skin);
        },
        1,
      );

      // A traveling reflection crosses the crown, shoulder plates and chest.
      const sweep = still ? -10 : (t * 17) % 84 - 7;
      const metal = (x: number, y: number, color: RGB) =>
        Math.abs(x + y * 0.55 - sweep) < 0.7 ? PAL.glint : color;
      pushBox(quads, 9, 3.6, 9, [0, -6.75, 0], headPitch, headYaw, [0, -6.2, 0],
        bodyYaw, bodyPitch, bob, (face, u, v, width, height) => {
          if (face === "bottom") return PAL.rim;
          if (face === "top") return u < 2 ? PAL.facet : PAL.aqua;
          if (face === "front" && u === 4) return v === 2 ? eyeRgb : PAL.glint;
          if (v === height - 1) return PAL.deep;
          return metal(u, v, u === 0 || u === width - 1 ? PAL.deep :
            v === 0 || u === 2 ? PAL.facet : PAL.aqua);
        });

      // The dark inset frames a diamond that changes color with voice and work.
      pushBox(quads, 8, 12, 5, [0, 0, 0], 0, 0, [0, -0.2, 0],
        bodyYaw, bodyPitch, bob, (face, u, v) => {
          if (face !== "front") return face === "top" ? PAL.facet : PAL.deep;
          const x = Math.abs(u - 3.5);
          const radius = x + Math.abs(v - 4.5);
          if (v >= 10) return x < 1 && v === 10 ? PAL.facet : PAL.rim;
          if (radius === 1) return listening || busy ? eyeRgb : PAL.glint;
          if (radius === 2 || v < 2 - x) return PAL.rim;
          if (v === 9 || v === 7 - x + 0.5) return PAL.deep;
          return metal(u, v + 8, x === 3.5 || v < 2 ? PAL.facet : PAL.aqua);
        });

      for (const side of [-1, 1]) {
        const pitch = side === 1 ? armRightPitch : armLeftPitch;
        const shoulder: Vec3 = [side * 6.1, -5, 0];
        pushBox(quads, 3.6, 11.2, 3.6, [0, 4.8, 0], pitch, 0, shoulder,
          bodyYaw, bodyPitch, bob, (_, u, v) => {
            if (v === 4) return u ? PAL.aqua : PAL.deep;
            return v === 5 ? PAL.skin : PAL.rim;
          }, 2);
        pushBox(quads, 4.6, 4.7, 5, [0, 1.1, 0], pitch, 0, shoulder,
          bodyYaw, bodyPitch, bob, (face, u, v) => {
            if (face === "bottom" || v === 2) return PAL.deep;
            return metal(side * 6 + u + 3, v + 8, v === 0 ? PAL.facet : PAL.aqua);
          }, 1.6);
      }

      // 4B. 3D PIXELATED MINECRAFT DIAMOND SWORD held firmly in right hand!
      // Extruded voxel pixel grid locked directly to the right arm shoulder pivot so it swings naturally.
      const shimmer = Math.sin(t * 4.2) * 0.5 + 0.5;
      // Keep the grip in the fist as the wrist turns the blade upright.
      const grip: Vec3 = [2.6, 8.54, 3.1];
      const hand = rotateX(grip, armRightPitch);
      const bladePitch = armRightPitch - salute * 1.15;
      const roll = salute * 0.65;
      for (const [gx, gy, baseRgb] of DIAMOND_SWORD_PIXELS) {
        const isCore = baseRgb === PAL.bladeCore;
        const rgb: RGB = isCore && shimmer > 0.65
          ? [235, 255, 255]
          : baseRgb;
        // Diagonal voxel blade sits in hand pointing forward-up in the character's right fist
        const x = (gx - 2) * 0.92;
        const y = (gy - 11) * 0.92;
        const sx = x * Math.cos(roll) + y * Math.sin(roll);
        const sy = y * Math.cos(roll) - x * Math.sin(roll);
        const sz = (gx - 2) * 0.25;
        pushBox(
          quads,
          0.92,
          0.92,
          0.95,
          [sx, sy, sz],
          bladePitch,
          0,
          [6.1 + hand[0], -5 + hand[1], hand[2]],
          bodyYaw,
          bodyPitch,
          bob,
          () => rgb,
          2,
        );
      }

      for (const side of [-1, 1]) {
        pushBox(quads, 3.8, 11.2, 3.8, [0, 5.4, 0],
          side === 1 ? legRightPitch : legLeftPitch, 0, [side * 2, 5.8, 0],
          bodyYaw, bodyPitch, bob, (face, u, v) => {
            if (face === "bottom") return PAL.bootSole;
            if (v >= 4) return v === 4 ? PAL.facet : u === 0 ? PAL.deep : PAL.aqua;
            return pixHash(u, v, 15 + side * 2) > 0.55 ? PAL.pantsDark : PAL.pants;
          }, 2);
      }

      // Painter's sort back-to-front for solid 3D occlusion
      quads.sort((a, b) => a.depth - b.depth);
      ctx.lineWidth = 0.65;
      ctx.lineJoin = "bevel";
      let previous = "";
      for (let i = 0; i < quads.length; i++) {
        const q = quads[i];
        const [s0, s1, s2, s3] = q.pts;
        if (q.color !== previous) {
          ctx.fillStyle = ctx.strokeStyle = previous = q.color;
        }
        ctx.beginPath();
        ctx.moveTo(s0[0], s0[1]);
        ctx.lineTo(s1[0], s1[1]);
        ctx.lineTo(s2[0], s2[1]);
        ctx.lineTo(s3[0], s3[1]);
        ctx.closePath();
        ctx.fill();
        ctx.stroke();
      }

      // Pixelated 3D voice equalizer bars next to the character's head when voice chat is active
      if (listening) {
        const lvl = Math.min(1, level * 2.6);
        for (let b = 0; b < 3; b++) {
          const wave = Math.abs(Math.sin(t * 7.5 + b * 1.35));
          const blocks = Math.max(1, Math.min(5, Math.round(1 + wave * (1.4 + lvl * 3.6))));
          const bx = 22 + b * 6;
          const baseBy = 54;
          for (let k = 0; k < blocks; k++) {
            ctx.fillStyle = k >= 3 ? "#4AF0FF" : "#FF6E96";
            ctx.fillRect(bx, baseBy - k * 5, 4, 4);
          }
        }
      }

      // Tiny Minecraft floating pixel sparkles when active or listening
      if (!still && (busy || listening || salute > 0) && t - lastParticle > (listening ? 0.16 : 0.24)) {
        lastParticle = t;
        particles.push({
          x: cssW * 0.5 + (Math.random() - 0.5) * 62,
          y: cssH * 0.34 + (Math.random() - 0.5) * 18,
          vy: -14 - Math.random() * 14,
          life: 0,
          maxLife: 0.9 + Math.random() * 0.45,
          size: Math.random() > 0.5 ? 4 : 3,
          color: listening ? "#FF6E96" : Math.random() > 0.5 ? "#4AF0FF" : "#8BFA8B",
        });
      }
      for (let i = particles.length - 1; i >= 0; i--) {
        const pt = particles[i];
        pt.life += dt;
        pt.y += pt.vy * dt;
        if (pt.life >= pt.maxLife) {
          particles.splice(i, 1);
          continue;
        }
        const a = 1 - pt.life / pt.maxLife;
        ctx.save();
        ctx.globalAlpha = a;
        ctx.fillStyle = pt.color;
        ctx.fillRect(Math.round(pt.x), Math.round(pt.y), pt.size, pt.size);
        ctx.restore();
      }

    };

    const restart = () => {
      window.cancelAnimationFrame(rafId);
      last = due = 0;
      if (reduced.matches) {
        particles.length = 0;
        t = stride = breath = 0;
      }
      if (!document.hidden) rafId = window.requestAnimationFrame(render);
    };
    wakeRenderer.current = () => {
      due = 0;
      if (!rafId && !document.hidden) rafId = window.requestAnimationFrame(render);
    };
    document.addEventListener("visibilitychange", restart);
    reduced.addEventListener("change", restart);
    restart();
    return () => {
      document.removeEventListener("visibilitychange", restart);
      reduced.removeEventListener("change", restart);
      window.cancelAnimationFrame(rafId);
    };
  }, [audioLevel]);

  const voiceTapTimerRef = useRef<number | null>(null);
  const lastScheduledTapMsRef = useRef(0);

  const cancelPendingVoiceTap = () => {
    if (voiceTapTimerRef.current !== null) {
      window.clearTimeout(voiceTapTimerRef.current);
      voiceTapTimerRef.current = null;
    }
  };

  const scheduleVoiceTap = () => {
    const now = performance.now();
    if (now - lastScheduledTapMsRef.current < 140) return;
    lastScheduledTapMsRef.current = now;
    cancelPendingVoiceTap();
    voiceTapTimerRef.current = window.setTimeout(() => {
      voiceTapTimerRef.current = null;
      void handleCharacterVoiceTap();
    }, 220);
  };

  const handleFormSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    cancelPendingVoiceTap();
    const trimmed = input.trim();
    if (!trimmed) return;
    // G002: Mid-task typed steering — dispatch immediately via `steer_instruction` without waiting
    // for the active run's `submit_instruction` promise or locking the input field!
    if (isSteerableTaskActive) {
      setSubmissionFailed(false);
      setInput("");
      try {
        await onSteer(trimmed);
      } catch {
        setSubmissionFailed(true);
      }
      return;
    }
    if (submitting) return;
    setSubmitting(true);
    setSubmissionFailed(false);
    setDismissedReply("");
    try {
      await onSubmit(trimmed);
      setInput("");
    } catch {
      setSubmissionFailed(true);
    } finally {
      setSubmitting(false);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      if (quickOpen) {
        setQuickOpen(false);
      } else {
        void onStop();
      }
      return;
    }
    // G017: Dedicated keyboard mute / mic toggle (`Ctrl+Shift+M`) inside the floating assistant
    if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "m") {
      e.preventDefault();
      if (status.mic_active) {
        void onStopVoice();
      } else {
        void onStartVoice();
      }
    }
  };

  const handleCharacterVoiceTap = async () => {
    if (voiceToggleBusyRef.current) return;
    voiceToggleBusyRef.current = true;
    try {
      // G011: Tapping while Neuro is speaking stops TTS cleanly WITHOUT unexpectedly activating the mic!
      if (status.tts_active) {
        await onStopSpeaking();
      } else if (status.mic_active) {
        await onStopVoice();
      } else {
        await onStartVoice();
      }
    } catch {
      // Errors surface in main dashboard status
    } finally {
      window.setTimeout(() => {
        voiceToggleBusyRef.current = false;
      }, 180);
    }
  };

  const handleCopyReply = async () => {
    if (!replyText) return;
    try {
      await navigator.clipboard.writeText(replyText);
      setCopiedReply(true);
      window.setTimeout(() => setCopiedReply(false), 1600);
    } catch {
      // Ignore clipboard permission errors in restricted contexts
    }
  };

  return (
    <div
      ref={panelRef}
      className="w-full h-full flex flex-col items-center justify-start select-none bg-transparent overflow-hidden"
      onKeyDown={handleKeyDown}
      onMouseMove={(e) => {
        const rect = e.currentTarget.getBoundingClientRect();
        const nx = ((e.clientX - rect.left) / Math.max(1, rect.width)) * 2 - 1;
        const ny = ((e.clientY - rect.top) / Math.max(1, rect.height)) * 2 - 1;
        pointerYawRef.current = Math.max(-1, Math.min(1, nx));
        pointerPitchRef.current = Math.max(-1, Math.min(1, ny));
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        void onOpenMain();
      }}
    >
      {/* Pure 3D Pixelated Living Minecraft Character: Tap/Touch = Toggle Voice, Drag = Move */}
      <div className="relative w-[180px] h-[160px] shrink-0">
        <button
          type="button"
          aria-pressed={status.mic_active}
          aria-label={status.mic_active ? "Mute Neuro voice chat" : "Activate Neuro voice chat"}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            tapGestureRef.current = {
              active: true,
              startX: e.clientX,
              startY: e.clientY,
              dragged: false,
            };
          }}
          onPointerMove={(e) => {
            const g = tapGestureRef.current;
            if (!g.active || g.dragged) return;
            const dx = e.clientX - g.startX;
            const dy = e.clientY - g.startY;
            if (dx * dx + dy * dy >= 36) {
              g.dragged = true;
              g.active = false;
              cancelPendingVoiceTap();
              void getCurrentWindow().startDragging().catch(() => {});
            }
          }}
          onPointerUp={() => { tapGestureRef.current.active = false; }}
          onClick={(event) => {
            if (event.detail === 0 || !tapGestureRef.current.dragged) scheduleVoiceTap();
          }}
          onPointerCancel={() => {
            tapGestureRef.current.active = false;
            cancelPendingVoiceTap();
          }}
          className="relative w-[180px] h-[160px] flex items-center justify-center bg-transparent cursor-pointer"
        >
          <canvas
            ref={canvasRef}
            style={{ width: "180px", height: "160px", imageRendering: "pixelated" }}
            className="pointer-events-none block"
            aria-hidden="true"
          />

        </button>
        {/* Compact Always-Reachable Controls: Stop (`G004`), Silence TTS (`G011`), Quick Options (`G018`, `G050`) */}
        <div className="absolute top-1 right-1 flex flex-col gap-1 z-10">
          {isStoppableState && (
            <button
              type="button"
              onClick={() => void onStop()}
              aria-label="Emergency Stop"
              title="Stop active task or voice (Esc)"
              className="h-6 px-2 rounded-full bg-rose-600/90 hover:bg-rose-500 text-white text-[10px] font-semibold inline-flex items-center gap-1 shadow cursor-pointer"
            >
              <Square className="w-2.5 h-2.5 fill-current" aria-hidden="true" />
              <span>Stop</span>
            </button>
          )}
          {status.tts_active && (
            <button
              type="button"
              onClick={() => void onStopSpeaking()}
              aria-label="Stop speaking"
              title="Silence spoken reply without stopping task"
              className="h-6 px-2 rounded-full bg-amber-500/85 hover:bg-amber-400 text-slate-950 text-[10px] font-semibold inline-flex items-center gap-1 shadow cursor-pointer"
            >
              <VolumeX className="w-3 h-3" aria-hidden="true" />
              <span>Mute</span>
            </button>
          )}
          <button
            type="button"
            aria-expanded={quickOpen}
            aria-label="Toggle quick assistant controls"
            title="Quick mode, voice language, hide & dock options"
            onClick={() => setQuickOpen((v) => !v)}
            className="h-6 w-6 self-end rounded-full bg-black/55 hover:bg-black/75 border border-white/15 text-white flex items-center justify-center cursor-pointer"
          >
            <SlidersHorizontal className="w-3 h-3" aria-hidden="true" />
          </button>
        </div>
        <form
          onSubmit={handleFormSubmit}
          className="absolute inset-x-1 bottom-1 flex gap-1 items-center"
        >
          <input
            ref={inputRef}
            type="text"
            value={input}
            readOnly={submitting && !isSteerableTaskActive}
            onChange={(e) => {
              cancelPendingVoiceTap();
              setSubmissionFailed(false);
              setInput(e.target.value);
            }}
            onFocus={cancelPendingVoiceTap}
            placeholder={isSteerableTaskActive ? "Steer or refine active task…" : "Type a command"}
            spellCheck={false}
            autoComplete="off"
            aria-label="NeuroNest command input"
            className="nn-command min-w-0 flex-1 h-9 px-2 rounded-lg text-xs"
          />
          {input.trim() && (
            <button type="submit" disabled={submitting && !isSteerableTaskActive} aria-label="Send instruction"
              className="h-9 px-2 rounded-lg bg-[var(--nn-surface)] text-[var(--nn-text)] text-[11px] font-semibold cursor-pointer">
              {isSteerableTaskActive ? "Steer" : submitting ? "..." : "Go"}
            </button>
          )}
          {submissionFailed && (
            <button type="button"
              className="absolute bottom-11 w-full p-2 rounded-lg bg-[var(--nn-surface)] text-[var(--nn-text)] text-xs"
              onClick={() => { setSubmissionFailed(false); inputRef.current?.focus(); }}>
              <span role="alert">Command rejected. Edit and retry.</span>
            </button>
          )}
        </form>
      </div>

      {/* G010: In-place Selectable, Copyable & Expandable Text Response Card */}
      {hasVisibleReply && (
        <div
          role="region"
          aria-label="Assistant response"
          className="mt-1 w-[420px] nn-pill-glass rounded-2xl border border-white/15 px-3.5 py-2 text-[var(--nn-text)] shadow-[0_10px_28px_rgba(0,0,0,0.48)] select-text"
        >
          <div
            className={`text-[12px] leading-relaxed whitespace-pre-wrap break-words overflow-y-auto ${
              replyExpanded ? "max-h-[132px]" : "max-h-[54px]"
            }`}
          >
            {replyText}
          </div>
          <div className="mt-1.5 flex items-center justify-between gap-2 text-[11px] text-[var(--nn-text-muted)] select-none">
            <span className="truncate capitalize">{status.state.replace(/_/g, " ")}</span>
            <div className="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                onClick={() => void handleCopyReply()}
                aria-label="Copy response text"
                className="px-2 py-0.5 rounded-lg bg-white/10 hover:bg-white/20 text-[var(--nn-text)] inline-flex items-center gap-1 cursor-pointer"
              >
                {copiedReply ? <Check className="w-3 h-3" aria-hidden="true" /> : <Copy className="w-3 h-3" aria-hidden="true" />}
                <span>{copiedReply ? "Copied" : "Copy"}</span>
              </button>
              {replyText.length > 110 && (
                <button
                  type="button"
                  onClick={() => setReplyExpanded((v) => !v)}
                  aria-label={replyExpanded ? "Collapse response" : "Expand full response"}
                  className="px-2 py-0.5 rounded-lg bg-white/10 hover:bg-white/20 text-[var(--nn-text)] inline-flex items-center gap-0.5 cursor-pointer"
                >
                  {replyExpanded ? <ChevronUp className="w-3 h-3" /> : <ChevronDown className="w-3 h-3" />}
                  <span>{replyExpanded ? "Less" : "More"}</span>
                </button>
              )}
              <button
                type="button"
                onClick={() => {
                  setDismissedReply(replyText);
                  setReplyExpanded(false);
                }}
                aria-label="Dismiss response card"
                className="p-1 rounded-lg bg-white/10 hover:bg-white/20 text-[var(--nn-text)] cursor-pointer"
              >
                <X className="w-3 h-3" aria-hidden="true" />
              </button>
            </div>
          </div>
        </div>
      )}

      {showPanel && !status.pending_confirmation && (
        <div tabIndex={0} role="group" aria-label="Desktop controls"
          className="mt-1 w-[420px] nn-pill-glass rounded-2xl p-2.5 space-y-2 text-xs text-[var(--nn-text)] border border-white/15">
          <div className="flex items-center justify-between gap-2">
            <select
              aria-label="Interaction mode"
              value={status.mode}
              onChange={(e) => void onModeChange(e.target.value as InteractionMode)}
              className="px-2 py-1 rounded-lg bg-black/40 border border-white/15 text-[var(--nn-text)] text-xs"
            >
              <option value="execute">Execute Mode</option>
              <option value="answer">Answer Only</option>
              <option value="guide">Guide Highlight</option>
              <option value="draft">Draft Unsent</option>
            </select>
            <select
              aria-label="Voice language"
              value={voiceLanguage}
              onChange={(e) => void onVoiceLanguageChange(e.target.value as "auto" | "en" | "hi" | "te" | "kn")}
              className="px-2 py-1 rounded-lg bg-black/40 border border-white/15 text-[var(--nn-text)] text-xs"
            >
              <option value="auto">Auto (EN/HI/TE/KN)</option>
              <option value="en">English</option>
              <option value="hi">Hindi / Hinglish</option>
              <option value="te">Telugu</option>
              <option value="kn">Kannada</option>
            </select>
            <button type="button" className="nn-target px-2.5 py-1 rounded-lg bg-white/10 hover:bg-white/20 cursor-pointer"
              onClick={() => void onOpenMain()}>
              Control Center
            </button>
          </div>
          <div className="flex justify-center gap-2">
            <button type="button" className="nn-target px-3 py-1 rounded-lg bg-rose-500/25 text-rose-200 cursor-pointer" onClick={onStop}>Stop</button>
            <button type="button" className="nn-target px-3 py-1 rounded-lg bg-white/10 hover:bg-white/20 cursor-pointer"
              onClick={() => onToggleObservationPause(!observationPaused)}>
              {observationPaused ? "Resume screen observation" : "Pause screen observation"}
            </button>
          </div>
          <div className="flex justify-center gap-2">
            <button type="button" className="nn-target px-2.5 py-1 rounded-lg bg-white/10 cursor-pointer" aria-label="Dock top-left"
              onClick={() => onDock("top-left")}>Left</button>
            <button type="button" className="nn-target px-2.5 py-1 rounded-lg bg-white/10 cursor-pointer" aria-label="Dock top-center"
              onClick={() => onDock("top-center")}>Center</button>
            <button type="button" className="nn-target px-2.5 py-1 rounded-lg bg-white/10 cursor-pointer" aria-label="Dock top-right"
              onClick={() => onDock("top-right")}>Right</button>
            <button type="button" className="nn-target px-2.5 py-1 rounded-lg bg-white/10 cursor-pointer" aria-label="Hide floating assistant bar"
              onClick={onHideBar}>Hide</button>
            <button type="button" className="nn-target px-2.5 py-1 rounded-lg bg-rose-500/20 text-rose-200 cursor-pointer" aria-label="Close and Quit NeuroNest"
              onClick={onQuit}>Quit</button>
          </div>
        </div>
      )}

      {/* Bound High-Impact Action Confirmation Gate (`G121`: expandable full untruncated details) */}
      {status.pending_confirmation && (
        <div className="mt-1 w-[420px] nn-pill-glass rounded-2xl border border-white/15 px-4 py-2.5 text-[var(--nn-text)] space-y-2 shadow-[0_12px_32px_rgba(0,0,0,0.55)] select-text">
          <div className="flex items-start gap-2 text-amber-300 text-[12px]">
            <ShieldAlert className="w-4 h-4 shrink-0 mt-0.5" aria-hidden="true" />
            <div className="min-w-0 flex-1">
              <div className={`font-semibold text-[var(--nn-text)] ${confirmExpanded ? "whitespace-pre-wrap break-words" : "truncate"}`}>
                {status.pending_confirmation.action_summary}
              </div>
              <div className={`text-[11px] text-[var(--nn-text-muted)] mt-0.5 ${confirmExpanded ? "whitespace-pre-wrap break-words max-h-[140px] overflow-y-auto" : "line-clamp-2"}`}>
                {status.pending_confirmation.details}
              </div>
              {(status.pending_confirmation.details.length > 90 || status.pending_confirmation.action_summary.length > 48) && (
                <button
                  type="button"
                  onClick={() => setConfirmExpanded((v) => !v)}
                  className="mt-1 text-[11px] text-sky-300 hover:underline select-none cursor-pointer"
                >
                  {confirmExpanded ? "Show compact preview" : "Show full untruncated details"}
                </button>
              )}
            </div>
          </div>
          <div
            role="group"
            aria-label="Action confirmation choices"
            className="flex items-center justify-end gap-2"
          >
            <button
              ref={denyBtnRef}
              type="button"
              onClick={() => onConfirm(status.pending_confirmation!.token, false)}
              className="nn-target px-3.5 py-1.5 rounded-full text-[12px] font-semibold bg-white/12 text-[var(--nn-text)] hover:bg-white/20 cursor-pointer"
            >Deny</button>
            <button
              type="button"
              onClick={() => onRenewConfirmation(status.pending_confirmation!.token)}
              className="nn-target inline-flex items-center gap-1 px-3 py-1.5 rounded-full text-[12px] font-medium bg-amber-500/20 text-amber-300 hover:bg-amber-500/30 cursor-pointer"
            >
              <Clock className="w-3.5 h-3.5" aria-hidden="true" />
              <span>Extend</span>
            </button>
            <button
              type="button"
              onClick={() => onConfirm(status.pending_confirmation!.token, true)}
              className="nn-target px-3.5 py-1.5 rounded-full text-[12px] font-semibold bg-sky-500 text-white hover:bg-sky-400 cursor-pointer"
            >Confirm</button>
          </div>
        </div>
      )}
    </div>
  );
};
