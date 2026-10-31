// Draws `text` black on white into a PNG, large enough for Tesseract: the OCR canary of the E3 flow
// (TASK-3.4.4). Usage: gjs -m render-text.js <out.png> <width> <height> <text>
import Cairo from 'cairo';
import Pango from 'gi://Pango';
import PangoCairo from 'gi://PangoCairo';

const [path, width, height, ...words] = ARGV;
const surface = new Cairo.ImageSurface(Cairo.Format.RGB24, Number(width), Number(height));
const cr = new Cairo.Context(surface);
cr.setSourceRGB(1, 1, 1);
cr.paint();
cr.setSourceRGB(0, 0, 0);
const layout = PangoCairo.create_layout(cr);
layout.set_font_description(Pango.FontDescription.from_string('DejaVu Sans Bold 56'));
layout.set_text(words.join(' '), -1);
cr.moveTo(60, Number(height) / 2 - 50);
PangoCairo.show_layout(cr, layout);
surface.writeToPNG(path);
