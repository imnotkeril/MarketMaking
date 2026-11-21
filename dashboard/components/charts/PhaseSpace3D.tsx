/**
 * PhaseSpace3D — React Three Fiber 3D scatter for Panel 1.9.
 *
 * Coordinate cube is the semantic [-1,1]³ signal space:
 *   X = imbalance [-1,1]   Y = momentum [-1,1]   Z = spread_bps (normalized)
 *
 * The previous version drew only thin axis lines on a near-black background, so
 * the scene read as a flat, skewed "+" with the point cluster apparently
 * "sliding off" into a corner. The fix is a proper 3D scaffold that gives the
 * eye depth cues:
 *   - a floor grid on the y=-1 plane,
 *   - a faint wireframe bounding cube,
 *   - a corner axis triad with HTML labels (IMB / MOM / SPRD, −1 → +1),
 *   - a faint chronological trail line so the trajectory reads as motion,
 *   - damped OrbitControls.
 * The cluster's position in the cube is real signal (market state), so axes are
 * NOT auto-normalized — the cube stays semantic and is simply made legible.
 */
"use client";

import { useMemo } from "react";
import { Canvas } from "@react-three/fiber";
import { OrbitControls, Line, Html, Grid } from "@react-three/drei";
import type { PhaseSpacePoint } from "@/types";

const REGIME_COLOR: Record<string, string> = {
  Ranging: "#a78bfa",
  Trending: "#4ade80",
  Chaotic: "#fb7185",
};

type Bounds = { min: number; max: number };

/** Normalize a raw value into [-1,1] given its axis bounds (degenerate → 0). */
function norm(v: number, b: Bounds): number {
  const range = b.max - b.min;
  if (range < 1e-9) return 0;
  return ((v - b.min) / range) * 2 - 1;
}

/**
 * Per-axis bounds over the whole trail. Without this the cluster sticks to one
 * face of the cube — e.g. spread_bps is near-constant, so a fixed Z scale pins
 * every point to the same wall and the scene collapses to a 2D-looking plane.
 * Scaling each axis by its own observed range makes the cloud fill the cube.
 */
function computeBounds(trail: PhaseSpacePoint[]): { x: Bounds; y: Bounds; z: Bounds } {
  const x: Bounds = { min: Infinity, max: -Infinity };
  const y: Bounds = { min: Infinity, max: -Infinity };
  const z: Bounds = { min: Infinity, max: -Infinity };
  for (const p of trail) {
    x.min = Math.min(x.min, p.imbalance);
    x.max = Math.max(x.max, p.imbalance);
    y.min = Math.min(y.min, p.momentum);
    y.max = Math.max(y.max, p.momentum);
    z.min = Math.min(z.min, p.spread_bps);
    z.max = Math.max(z.max, p.spread_bps);
  }
  // 8% padding so points don't touch the cube walls.
  for (const b of [x, y, z]) {
    if (!Number.isFinite(b.min)) {
      b.min = -1;
      b.max = 1;
    }
    const pad = (b.max - b.min) * 0.08 || 0.1;
    b.min -= pad;
    b.max += pad;
  }
  return { x, y, z };
}

/** Faint wireframe edges of the [-1,1]³ cube. */
function CubeEdges() {
  const c = "#1e2633";
  const lw = 1;
  // top square (y=1), verticals; the bottom square is covered by the floor grid.
  return (
    <group>
      <Line points={[[-1, 1, -1], [1, 1, -1], [1, 1, 1], [-1, 1, 1], [-1, 1, -1]]} color={c} lineWidth={lw} />
      <Line points={[[-1, -1, -1], [-1, 1, -1]]} color={c} lineWidth={lw} />
      <Line points={[[1, -1, -1], [1, 1, -1]]} color={c} lineWidth={lw} />
      <Line points={[[1, -1, 1], [1, 1, 1]]} color={c} lineWidth={lw} />
      <Line points={[[-1, -1, 1], [-1, 1, 1]]} color={c} lineWidth={lw} />
    </group>
  );
}

function AxisLabel({ position, children, color }: { position: [number, number, number]; children: string; color: string }) {
  return (
    <Html position={position} center distanceFactor={6} pointerEvents="none">
      <span
        style={{
          color,
          font: "600 10px var(--font-jetbrains-mono), monospace",
          letterSpacing: "0.05em",
          whiteSpace: "nowrap",
          userSelect: "none",
        }}
      >
        {children}
      </span>
    </Html>
  );
}

/** Corner axis triad at (-1,-1,-1) so axes don't cut through the cluster. */
function AxisTriad() {
  const o: [number, number, number] = [-1, -1, -1];
  return (
    <group>
      <Line points={[o, [1, -1, -1]]} color="#f0a6ac" lineWidth={2} />
      <Line points={[o, [-1, 1, -1]]} color="#d4a72d" lineWidth={2} />
      <Line points={[o, [-1, -1, 1]]} color="#7a7a7a" lineWidth={2} />
      <AxisLabel position={[1.18, -1, -1]} color="#f0a6ac">IMB +</AxisLabel>
      <AxisLabel position={[-1, 1.18, -1]} color="#d4a72d">MOM +</AxisLabel>
      <AxisLabel position={[-1, -1, 1.18]} color="#7a7a7a">SPRD +</AxisLabel>
    </group>
  );
}

function Trail({ positions }: { positions: [number, number, number][] }) {
  if (positions.length < 2) return null;
  // Faint trajectory line. Kept low-opacity so it conveys motion without the
  // old "zig-zag web" dominating the scene.
  return <Line points={positions} color="#5a5a6a" lineWidth={1} transparent opacity={0.3} />;
}

function Points({ trail }: { trail: PhaseSpacePoint[] }) {
  const positions = useMemo<[number, number, number][]>(() => {
    const b = computeBounds(trail);
    return trail.map((p) => [norm(p.imbalance, b.x), norm(p.momentum, b.y), norm(p.spread_bps, b.z)]);
  }, [trail]);
  const colors = useMemo(() => trail.map((p) => REGIME_COLOR[p.regime] ?? "#888888"), [trail]);

  return (
    <group>
      <Trail positions={positions} />
      {positions.map((pos, i) => {
        const isLast = i === positions.length - 1;
        const age = positions.length > 1 ? i / (positions.length - 1) : 1; // 0 oldest -> 1 newest
        const opacity = isLast ? 1 : 0.18 + age * 0.55;
        return (
          <mesh key={i} position={pos}>
            <sphereGeometry args={[isLast ? 0.055 : 0.022 + age * 0.014, 14, 14]} />
            <meshBasicMaterial color={isLast ? "#ffffff" : colors[i]} transparent opacity={opacity} />
          </mesh>
        );
      })}
      {/* current point gets a soft halo ring for emphasis */}
      {positions.length > 0 && (
        <mesh position={positions[positions.length - 1]}>
          <sphereGeometry args={[0.085, 16, 16]} />
          <meshBasicMaterial color="#ffffff" transparent opacity={0.12} />
        </mesh>
      )}
    </group>
  );
}

export function PhaseSpace3D({ trail }: { trail: PhaseSpacePoint[] }) {
  return (
    <div className="absolute inset-0">
      <Canvas camera={{ position: [2.4, 1.8, 2.4], fov: 40 }} dpr={[1, 2]}>
        <color attach="background" args={["#0d0d0f"]} />
        <ambientLight intensity={1} />

        {/* floor grid on the y = -1 plane gives the cube a "ground" */}
        <Grid
          position={[0, -1, 0]}
          args={[2, 2]}
          cellSize={0.25}
          cellThickness={0.6}
          cellColor="#1c1c22"
          sectionSize={1}
          sectionThickness={1}
          sectionColor="#2c2c36"
          fadeDistance={12}
          fadeStrength={1}
          followCamera={false}
          infiniteGrid={false}
        />

        <CubeEdges />
        <AxisTriad />
        <Points trail={trail} />

        <OrbitControls
          enableZoom
          enablePan={false}
          enableDamping
          dampingFactor={0.12}
          minDistance={2}
          maxDistance={7}
          target={[0, 0, 0]}
        />
      </Canvas>
    </div>
  );
}
