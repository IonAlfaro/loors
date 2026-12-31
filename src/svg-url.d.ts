/** Lets TypeScript import the address of an SVG file. */

declare module "*.svg?url" {
  const src: string;
  export default src;
}
