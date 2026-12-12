/**
 * Public entry point for the shared design layer.
 *
 * Importing from `../design` (or `./design` inside src) pulls in the token,
 * motion and primitive stylesheets once, then exposes the primitives and
 * SVG icons. Consumers should not import the CSS files individually.
 */
import './tokens.css'
import './motion.css'

export * from './primitives'
export * from './icons'
