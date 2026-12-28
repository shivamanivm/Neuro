import React, { useEffect, useRef, useState } from "react";
import { Clock, ShieldAlert } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { AssistantStatusPayload, InteractionMode } from "../types";

interface FloatingPillProps {
  status: AssistantStatusPayload;
  audioLevel: number;
  observationPaused: boolean;
  stablePanelMode: boolean;
  switchScanEnabled: boolean;
  scanIntervalMs: number;
  voiceLanguage: "auto" | "en" | "hi" | "te" | "kn";
  onVoiceLanguageChange: (lang: "auto" | "en" | "hi" | "te" | "kn") => Promise<void>;
  onSubmit: (text: string) => Promise<void>;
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
  stroke: string;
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
  shirtMain: [18, 172, 184] as RGB,
  shirtAlt: [14, 148, 162] as RGB,
  shirtTrim: [110, 242, 245] as RGB,
  pants: [58, 68, 148] as RGB,
  pantsDark: [44, 52, 122] as RGB,
  boot: [88, 92, 102] as RGB,
  bootSole: [60, 64, 72] as RGB,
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

function add3(a: Vec3, b: Vec3): Vec3 {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}

// Deterministic pixel hash for crisp Minecraft noise shading
function pixHash(u: number, v: number, seed: number): number {
  const n = Math.sin(u * 127.1 + v * 311.7 + seed * 74.7) * 43758.5453;
  return n - Math.floor(n);
}

// Build a pixelated 3D box partitioned into sharp sub-grid quads on each visible face.
// Using local pivot transforms gives smooth Minecraft shoulder/hip/neck articulation!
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

  const xform = (pt: Vec3): Vec3 => {
    // 1. Box local offset relative to joint pivot
    let p = add3(pt, localOffset);
    // 2. Joint rotation (arms/legs swing around shoulder/hip, head turns at neck)
    if (jointYaw !== 0) p = rotateY(p, jointYaw);
    if (jointPitch !== 0) p = rotateX(p, jointPitch);
    // 3. Move joint into character space + breathing bob
    p = add3(p, [jointOrigin[0], jointOrigin[1] + bodyBobY, jointOrigin[2]]);
    // 4. Whole-character 3D yaw & slight downward perspective pitch
    p = rotateY(p, bodyYaw);
    p = rotateX(p, bodyPitch);
    return p;
  };

  const faces: Array<{
    id: FaceId;
    normal: Vec3;
    shade: number;
    gw: number;
    gh: number;
    corner: (u: number, v: number) => Vec3;
  }> = [
    {
      id: "front",
      normal: [0, 0, 1],
      shade: 1.0,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x0 + u * w, y0 + v * h, z1],
    },
    {
      id: "back",
      normal: [0, 0, -1],
      shade: 0.72,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x1 - u * w, y0 + v * h, z0],
    },
    {
      id: "right",
      normal: [1, 0, 0],
      shade: 0.86,
      gw: Math.max(1, Math.round(d / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x1, y0 + v * h, z1 - u * d],
    },
    {
      id: "left",
      normal: [-1, 0, 0],
      shade: 0.78,
      gw: Math.max(1, Math.round(d / gridUnit)),
      gh: Math.max(1, Math.round(h / gridUnit)),
      corner: (u, v) => [x0, y0 + v * h, z0 + u * d],
    },
    {
      id: "top",
      normal: [0, -1, 0],
      shade: 1.12,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(d / gridUnit)),
      corner: (u, v) => [x0 + u * w, y0, z0 + v * d],
    },
    {
      id: "bottom",
      normal: [0, 1, 0],
      shade: 0.56,
      gw: Math.max(1, Math.round(w / gridUnit)),
      gh: Math.max(1, Math.round(d / gridUnit)),
      corner: (u, v) => [x0 + u * w, y1, z1 - v * d],
    },
  ];

  for (const f of faces) {
    // Rotate normal for backface culling
    let n = f.normal;
    if (jointYaw !== 0) n = rotateY(n, jointYaw);
    if (jointPitch !== 0) n = rotateX(n, jointPitch);
    n = rotateY(n, bodyYaw);
    n = rotateX(n, bodyPitch);
    if (n[2] <= -0.02) continue;

    // Emit crisp pixel cells across the face
    for (let vy = 0; vy < f.gh; vy++) {
      for (let ux = 0; ux < f.gw; ux++) {
        const u0 = ux / f.gw;
        const u1 = (ux + 1) / f.gw;
        const v0 = vy / f.gh;
        const v1 = (vy + 1) / f.gh;
        const p0 = xform(f.corner(u0, v0));
        const p1 = xform(f.corner(u1, v0));
        const p2 = xform(f.corner(u1, v1));
        const p3 = xform(f.corner(u0, v1));
        const depth = (p0[2] + p1[2] + p2[2] + p3[2]) * 0.25;
        const rgb = faceGridColor(f.id, ux, vy, f.gw, f.gh);
        const col = shade(rgb, f.shade);
        out.push({ pts: [p0, p1, p2, p3], color: col, depth, stroke: col });
      }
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
  onToggleObservationPause,
  onDock,
  onQuit,
  onSubmit,
  onStop,
  onConfirm,
  onRenewConfirmation,
  onStartVoice,
  onStopVoice,
  onStopSpeaking,
  onOpenMain,
}) => {
  const panelRef = useRef<HTMLDivElement>(null);
  const showPanel = stablePanelMode || switchScanEnabled;
  const [input, setInput] = useState("");
  const [submissionFailed, setSubmissionFailed] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const denyBtnRef = useRef<HTMLButtonElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const energyRef = useRef(0);
  const targetEnergyRef = useRef(0);
  const audioLevelRef = useRef(0);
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
    audioLevelRef.current = audioLevel;
    const voiceBoost = status.mic_active ? Math.min(1, audioLevel * 1.45) : 0;
    const busyBoost = isBusy ? 0.85 : 0;
    targetEnergyRef.current = Math.min(1, Math.max(voiceBoost, busyBoost));
  }, [audioLevel, status.mic_active, isBusy]);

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

  // Compact transparent window centered right below the laptop camera
  useEffect(() => {
    const hasConfirm = Boolean(status.pending_confirmation);
    invoke("resize_assistant_window", {
      width: hasConfirm || showPanel ? 440 : 184,
      height: hasConfirm ? 320 : showPanel ? 286 : 164,
    }).catch(() => {});
  }, [status.pending_confirmation, showPanel]);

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
    const tStart = performance.now();
    let nextBlink = 2.4;
    let blinkEnd = 0;
    const particles: PixelParticle[] = [];
    let lastParticle = 0;

    const project = (p: Vec3): [number, number] => {
      const fov = 84;
      const zCam = fov - p[2];
      const scale = (3.1 * fov) / Math.max(18, zCam);
      return [cssW * 0.46 + p[0] * scale, cssH * 0.56 + p[1] * scale];
    };

    const render = (now: number) => {
      const t = (now - tStart) * 0.001;
      energyRef.current += (targetEnergyRef.current - energyRef.current) * 0.1;
      const e = energyRef.current;
      const busy = isBusyRef.current;
      const listening = isListeningRef.current;

      // Smooth spring interpolation toward the global desktop cursor position
      const targetHeadYaw = pointerYawRef.current * 0.72;
      const targetHeadPitch = pointerPitchRef.current * 0.42;
      smoothHeadYawRef.current += (targetHeadYaw - smoothHeadYawRef.current) * 0.16;
      smoothHeadPitchRef.current += (targetHeadPitch - smoothHeadPitchRef.current) * 0.16;

      // Natural blinking cycle
      if (t >= nextBlink) {
        blinkEnd = t + 0.13;
        nextBlink = t + 2.6 + (Math.sin(t * 7.3) * 0.5 + 0.5) * 2.8;
      }
      const blinking = t < blinkEnd;

      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, cssW, cssH);
      ctx.imageSmoothingEnabled = false;

      // Living character pose: torso subtly leans toward the cursor while head locks on tightly!
      // Note canvas +Y is downward: negative rotateX tilts top/front DOWN toward +Y cursor!
      const bob = Math.sin(t * (2.6 + e * 3.8)) * (0.45 + e * 0.65) - (busy ? 0.8 : 0);
      const bodyYaw = -0.18 + smoothHeadYawRef.current * 0.24 + Math.sin(t * 0.7) * 0.08;
      const bodyPitch = -0.10;
      const headYaw = smoothHeadYawRef.current * 0.92;
      const headPitch = -smoothHeadPitchRef.current * 0.9 + (listening ? 0.06 : 0);
      const swingSpeed = busy ? 7.8 : 2.1;
      const swingAmp = busy ? 0.55 : 0.11 + e * 0.22;
      const armLeftPitch = -Math.sin(t * swingSpeed) * swingAmp;
      // Right arm holds the Diamond Sword forward toward the viewer, swinging smoothly!
      const armRightPitch = 0.36 + Math.sin(t * swingSpeed) * (busy ? 0.55 : 0.14) + (listening ? 0.20 : 0);
      const legLeftPitch = Math.sin(t * swingSpeed) * (swingAmp * 0.55);
      const legRightPitch = -Math.sin(t * swingSpeed) * (swingAmp * 0.55);

      // Soft grounded 3D contact shadow under boots (+ pixel voice ring when mic is active!)
      const shadowScale = 1 - Math.max(-1, Math.min(1, bob)) * 0.08;
      ctx.save();
      ctx.fillStyle = listening ? "rgba(255, 86, 146, 0.34)" : "rgba(8, 12, 24, 0.30)";
      ctx.beginPath();
      ctx.ellipse(cssW * 0.46, cssH * 0.89, 24 * shadowScale, 7.5 * shadowScale, 0, 0, Math.PI * 2);
      ctx.fill();
      if (listening) {
        const pulse = 0.5 + 0.5 * Math.sin(t * 5.2);
        const lvl = Math.min(1, audioLevelRef.current * 2.2);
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

      // 2. TORSO (8 x 12 x 4 voxels — teal hoodie with glowing pixel core emblem!)
      pushBox(
        quads,
        8,
        12,
        4,
        [0, 0, 0],
        0,
        0,
        [0, -0.2, 0],
        bodyYaw,
        bodyPitch,
        bob,
        (face, u, v, _gw, _gh) => {
          const weave = pixHash(u, v, 5) > 0.62 ? PAL.shirtAlt : PAL.shirtMain;
          if (face === "front" && v === 0 && (u === 3 || u === 4)) return PAL.skinShadow;
          if (face === "front" && v >= 3 && v <= 4 && u >= 3 && u <= 4) {
            return listening ? PAL.eyeListen : PAL.shirtTrim;
          }
          if (face === "front" && v === 11) return PAL.pantsDark;
          return weave;
        },
        2,
      );

      // 3. LEFT ARM (4 x 12 x 4, pivoted at shoulder [-6, -5.2, 0])
      pushBox(
        quads,
        3.6,
        11.2,
        3.6,
        [0, 4.8, 0],
        armLeftPitch,
        0,
        [-5.9, -5.0, 0],
        bodyYaw,
        bodyPitch,
        bob,
        (_face, u, v) => {
          if (v < 2) return u % 2 === 0 ? PAL.shirtMain : PAL.shirtAlt;
          return pixHash(u, v, 9) > 0.6 ? PAL.skinShadow : PAL.skin;
        },
        2,
      );

      // 4. RIGHT ARM (4 x 12 x 4, pivoted at shoulder [5.9, -5.0, 0])
      pushBox(
        quads,
        3.6,
        11.2,
        3.6,
        [0, 4.8, 0],
        armRightPitch,
        0,
        [5.9, -5.0, 0],
        bodyYaw,
        bodyPitch,
        bob,
        (_face, u, v) => {
          if (v < 2) return u % 2 === 0 ? PAL.shirtMain : PAL.shirtAlt;
          return pixHash(u, v, 11) > 0.6 ? PAL.skinShadow : PAL.skin;
        },
        2,
      );

      // 4B. 3D PIXELATED MINECRAFT DIAMOND SWORD held firmly in right hand!
      // Extruded voxel pixel grid locked directly to the right arm shoulder pivot so it swings naturally.
      const shimmer = Math.sin(t * 4.2) * 0.5 + 0.5;
      for (const [gx, gy, baseRgb] of DIAMOND_SWORD_PIXELS) {
        const isCore = baseRgb === PAL.bladeCore;
        const rgb: RGB = isCore && shimmer > 0.65
          ? [235, 255, 255]
          : baseRgb;
        // Diagonal voxel blade sits in hand pointing forward-up in the character's right fist
        const sx = 0.8 + gx * 0.92;
        const sy = 9.0 + (gy - 11.5) * 0.92;
        const sz = 2.6 + gx * 0.25;
        pushBox(
          quads,
          0.92,
          0.92,
          0.95,
          [sx, sy, sz],
          armRightPitch,
          0,
          [5.9, -5.0, 0],
          bodyYaw,
          bodyPitch,
          bob,
          () => rgb,
          2,
        );
      }

      // 5. LEFT LEG (4 x 12 x 4, pivoted at hip [-2.0, 5.8, 0])
      pushBox(
        quads,
        3.8,
        11.2,
        3.8,
        [0, 5.4, 0],
        legLeftPitch,
        0,
        [-2.0, 5.8, 0],
        bodyYaw,
        bodyPitch,
        bob,
        (face, u, v) => {
          if (v >= 5 || face === "bottom") return u === 0 ? PAL.bootSole : PAL.boot;
          return pixHash(u, v, 13) > 0.55 ? PAL.pantsDark : PAL.pants;
        },
        2,
      );

      // 6. RIGHT LEG (4 x 12 x 4, pivoted at hip [2.0, 5.8, 0])
      pushBox(
        quads,
        3.8,
        11.2,
        3.8,
        [0, 5.4, 0],
        legRightPitch,
        0,
        [2.0, 5.8, 0],
        bodyYaw,
        bodyPitch,
        bob,
        (face, u, v) => {
          if (v >= 5 || face === "bottom") return u === 0 ? PAL.bootSole : PAL.boot;
          return pixHash(u, v, 17) > 0.55 ? PAL.pantsDark : PAL.pants;
        },
        2,
      );

      // Painter's sort back-to-front for solid 3D occlusion
      quads.sort((a, b) => a.depth - b.depth);
      for (let i = 0; i < quads.length; i++) {
        const q = quads[i];
        const s0 = project(q.pts[0]);
        const s1 = project(q.pts[1]);
        const s2 = project(q.pts[2]);
        const s3 = project(q.pts[3]);
        ctx.fillStyle = q.color;
        ctx.strokeStyle = q.stroke;
        ctx.lineWidth = 0.65;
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
        const lvl = Math.min(1, audioLevelRef.current * 2.6);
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
      if ((busy || listening) && t - lastParticle > (listening ? 0.16 : 0.24)) {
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
        pt.life += 0.016;
        pt.y += pt.vy * 0.016;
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

      rafId = window.requestAnimationFrame(render);
    };

    rafId = window.requestAnimationFrame(render);
    return () => window.cancelAnimationFrame(rafId);
  }, []);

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
    if (!trimmed || submitting) return;
    setSubmitting(true);
    setSubmissionFailed(false);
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
      void onStop();
    }
  };

  const handleCharacterVoiceTap = async () => {
    if (voiceToggleBusyRef.current) return;
    voiceToggleBusyRef.current = true;
    try {
      if (status.tts_active) {
        await onStopSpeaking();
        if (!status.mic_active) {
          await onStartVoice();
        }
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
        <form
          onSubmit={handleFormSubmit}
          className="absolute inset-x-1 bottom-1 flex gap-1 items-center"
        >
          <input
            ref={inputRef}
            type="text"
            value={input}
            readOnly={submitting}
            onChange={(e) => {
              cancelPendingVoiceTap();
              setSubmissionFailed(false);
              setInput(e.target.value);
            }}
            onFocus={cancelPendingVoiceTap}
            placeholder="Type a command"
            spellCheck={false}
            autoComplete="off"
            aria-label="NeuroNest command input"
            className="nn-command min-w-0 flex-1 h-9 px-2 rounded-lg text-xs"
          />
          {input.trim() && (
            <button type="submit" disabled={submitting} aria-label="Send instruction"
              className="h-9 w-9 rounded-lg bg-[var(--nn-surface)] text-[var(--nn-text)]">
              {submitting ? "..." : "Go"}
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

      {showPanel && !status.pending_confirmation && (
        <div tabIndex={0} role="group" aria-label="Desktop controls"
          className="nn-pill-glass rounded-2xl p-2 text-sm text-[var(--nn-text)]">
          <div className="flex justify-center gap-2">
            <button type="button" className="nn-target px-3" onClick={onStop}>Stop</button>
            <button type="button" className="nn-target px-3"
              onClick={() => onToggleObservationPause(!observationPaused)}>
              {observationPaused ? "Resume screen observation" : "Pause screen observation"}
            </button>
          </div>
          <div className="flex justify-center gap-2">
            <button type="button" className="nn-target px-3" aria-label="Dock top-left"
              onClick={() => onDock("top-left")}>Left</button>
            <button type="button" className="nn-target px-3" aria-label="Dock top-center"
              onClick={() => onDock("top-center")}>Center</button>
            <button type="button" className="nn-target px-3" aria-label="Dock top-right"
              onClick={() => onDock("top-right")}>Right</button>
            <button type="button" className="nn-target px-3" aria-label="Close and Quit NeuroNest"
              onClick={onQuit}>Quit</button>
          </div>
        </div>
      )}

      {/* Bound High-Impact Action Confirmation Gate (only appears if a safety confirmation token is pending) */}
      {status.pending_confirmation && (
        <div className="mt-1 w-[420px] nn-pill-glass rounded-2xl border border-white/15 px-4 py-2.5 text-[var(--nn-text)] space-y-2 shadow-[0_12px_32px_rgba(0,0,0,0.55)]">
          <div className="flex items-start gap-2 text-amber-300 text-[12px]">
            <ShieldAlert className="w-4 h-4 shrink-0 mt-0.5" aria-hidden="true" />
            <div className="min-w-0">
              <div className="font-semibold text-[var(--nn-text)] truncate">
                {status.pending_confirmation.action_summary}
              </div>
              <div className="text-[11px] text-[var(--nn-text-muted)] mt-0.5 line-clamp-2">
                {status.pending_confirmation.details}
              </div>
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
