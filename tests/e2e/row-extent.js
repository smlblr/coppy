#!/usr/bin/env gjs -m
// Prints, per recorded frame, the widest horizontal run of the selected row's colour: the list's
// width in each frame of a `live-drive.js rec` recording (TASK-2.3.4-R6). Consecutive equal lines
// collapse with `uniq -f1 -c`. Usage: row-extent.js <dir> <r> <g> <b>
import GdkPixbuf from 'gi://GdkPixbuf';
import Gio from 'gi://Gio';

const [dir, r, g, b] = ARGV;
const [R, G, B] = [r, g, b].map(Number);
const names = [];
const children = Gio.File.new_for_path(dir).enumerate_children('standard::name', 0, null);
for (let info; (info = children.next_file(null));)
    names.push(info.get_name());
names.sort();
for (const name of names) {
    const pixbuf = GdkPixbuf.Pixbuf.new_from_file(`${dir}/${name}`);
    const pixels = pixbuf.get_pixels(), stride = pixbuf.get_rowstride(), n = pixbuf.get_n_channels();
    let best = null;
    for (let y = 0; y < pixbuf.get_height(); y += 2) {
        let x0 = -1, x1 = -1, count = 0;
        for (let x = 0; x < pixbuf.get_width(); x++) {
            const o = y * stride + x * n;
            if (Math.abs(pixels[o] - R) < 12 && Math.abs(pixels[o + 1] - G) < 12 && Math.abs(pixels[o + 2] - B) < 12) {
                count++;
                if (x0 < 0)
                    x0 = x;
                x1 = x;
            }
        }
        if (count > 200 && (!best || count > best.count))
            best = {y, x0, x1, count};
    }
    print(name, best ? `y=${best.y} x=${best.x0}..${best.x1} w=${best.x1 - best.x0 + 1}` : '-');
}
