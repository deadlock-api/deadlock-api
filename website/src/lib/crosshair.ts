import type { CrosshairImage, CrosshairSettings } from "~/lib/wasm/crosshair";

/** Every in-game crosshair share code starts with this. */
export const CROSSHAIR_CODE_PREFIX = "DL.";

/** A crosshair setting as a console command: `citadel_crosshair_dot_size 4`. */
const CONSOLE_COMMAND = /(^|[;\s])(citadel_)?crosshair_\w+\s+\S/;

/** Whether `code` looks like something the crosshair module reads: a share code or crosshair console commands. */
export function isCrosshairCode(code: string): boolean {
  return code.startsWith(CROSSHAIR_CODE_PREFIX) || CONSOLE_COMMAND.test(code);
}

/** The game's defaults, which a code only overrides where it differs. */
export const DEFAULT_CROSSHAIR_SETTINGS: CrosshairSettings = {
  themed: false,
  pip_gap_static: false,
  pip_width: 2,
  pip_height: 16,
  pip_gap: 4,
  pip_opacity: 0.5,
  pip_outline_border: 1,
  pip_outline_gap: 0,
  pip_outline_opacity: 0.7,
  dot_size: 4,
  dot_opacity: 0.7,
  dot_outline_border: 2,
  dot_outline_gap: 0,
  dot_outline_opacity: 0.7,
  color_r: 255,
  color_g: 255,
  color_b: 255,
  outline_color_r: 0,
  outline_color_g: 0,
  outline_color_b: 0,
};

/** `DEFAULT_CROSSHAIR_SETTINGS` as a share code, for the server and until the crosshair module has loaded. */
export const DEFAULT_CROSSHAIR_CODE =
  "DL.AQDAdYkfAQK4NAKGAgIOAQWik5vGAgIFZmFsc2UCDgEFxvj3.gYCBWZhbHNlAgoBBe2f6qYGAgEyAgsBBbTE1vMMAgIxNgIKAQXLpNHpBwIBNAIMAQXl3ZnSBAIDMC41AgoBBfOHp7YDAgExAgoBBffx1KAFAgEwAgwBBdbB3b4MAgMwLjcCCgEFksLJ8AkCATQCCwEE1eWHeQIDMC43AgoBBZ26.vcPAgEyAgoBBdzgptAPAgEwAgwBBdmyhakIAgMwLjcCDAEFnMH9hgECAzI1NQIMAQWBiICZBwIDMjU1AgwBBbOa8uMEAgMyNTUCCgEFmajT9wcCATACCgEF29DgoQMCATACCgEF7M.L6AUCATA=";

/** `DEFAULT_CROSSHAIR_SETTINGS` drawn for a 1080p screen, as the crosshair module draws it. */
export const DEFAULT_CROSSHAIR_IMAGE =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAADQAAAA0CAYAAADFeBvrAAABzUlEQVR4Ae3AA6AkWZbG8f937o3IzKdyS2Oubdu2bdu2bdu2bWmMnpZKr54yMyLu+Xa3anqmhztr1S/4v4Xg/xYq//l+juf0FvznofJfwPZfAEh6Of5zEfzfQvB/C8H/LQT/txD830LwfwvB/y0E/7cQ/N9C8H8Lwf8tBP+3EPzfQvB/C8H/LVT+C0h6Of5rIP5vIfi/hcp/rpuB9wZeiiv+Bvhu4Hb+cyD+89wMfBmwyXM6BD4BuJ3/eFSe7ef4j/EWXPHewOZ7vdd73fHN3/zNJwE++IM/+ML3fM/33AS8N/B5XPFz/Md4CwDxbD9n+y/4d5D0csBbcMWPA7Plcnk0n883AFar1dFisdgA1sDbc8XP2f4L/h0kvRzwFgDB/y1UHkDSy/Ef52+AV/zgD/7gC9/8zd8MwAd/8AdfADaAv+EBJL0c/zEQ/3luBr4M2OQ5HQKfANzOfzwK/3n2gD8BzgCngQb8JfBlwO3850D830LwfwuV/3w/x3N6C/7zUPkvYPsvACS9HP+5CP5vIfi/heD/FoL/Wwj+byH4v4Xg/xaC/1sI/m8h+L+F4P8Wgv9bCP5vIfi/heD/Fir/BSS9HP81EP+3EPzfwj8CASJAr9rCgNUAAAAASUVORK5CYII=";

/** A PNG data URL of `image`, for an `<img>`. Browser only: it draws on a canvas. */
export function toPngDataUrl(image: CrosshairImage): string {
  const canvas = document.createElement("canvas");
  canvas.width = image.size;
  canvas.height = image.size;
  const pixels = new Uint8ClampedArray(image.pixels.length);
  pixels.set(image.pixels);
  canvas.getContext("2d")?.putImageData(new ImageData(pixels, image.size, image.size), 0, 0);
  return canvas.toDataURL("image/png");
}
