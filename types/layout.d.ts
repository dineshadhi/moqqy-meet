// Types for moqqy-meet/layout: sizing video tiles to fill an area.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

/** The widest shape a tile may take (width / height): 16 / 9. */
export const WIDEST: number;
/** The tallest shape on a wide area: 3 / 4. */
export const TALLEST_WIDE: number;
/** The tallest shape on an upright area: 9 / 16. */
export const TALLEST_UPRIGHT: number;

/** A grid of equal tiles, in whole pixels. */
export interface TileGrid {
  cols: number;
  rows: number;
  w: number;
  h: number;
}

/**
 * Lays out `n` equal tiles in a `width` x `height` area with `gap` pixels
 * between them, as large as the area allows. Null when nothing fits.
 */
export function fitTiles(
  n: number,
  width: number,
  height: number,
  gap?: number,
  shape?: { widest?: number; tallest?: number },
): TileGrid | null;
