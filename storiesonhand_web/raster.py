"""Bounded raster input for the readers; never dispatch arbitrary file loaders."""
from functools import wraps
from pathlib import Path
import pyvips as vips

# Do not retain private page buffers in the process-wide operation cache.
vips.cache_set_max(0)


def codec(operation):
    @wraps(operation)
    def wrapped(*args, **kwargs):
        try:
            return operation(*args, **kwargs)
        except vips.Error as exc:
            raise OSError('Cannot process image.') from exc
    return wrapped


class Image:
    def __init__(self, pixels, fmt=None):
        self.pixels = pixels
        self.format = fmt
        self.info = {}
        if pixels.get_typeof('icc-profile-data'):
            self.info['icc_profile'] = pixels.get('icc-profile-data')
        self.n_frames = pixels.get('n-pages') if pixels.get_typeof('n-pages') else 1

    @classmethod
    @codec
    def open(cls, stream):
        stream.seek(0)
        raw = stream.read(64 * 1024**2 + 1)
        if len(raw) > 64 * 1024**2:
            raise ValueError('Image exceeds input limit.')
        if raw.startswith(b'\xff\xd8\xff'):
            fmt = 'JPEG'
            pixels = vips.Image.jpegload_buffer(raw, fail_on='error')
        elif raw.startswith(b'\x89PNG\r\n\x1a\n'):
            fmt = 'PNG'
            pixels = vips.Image.pngload_buffer(raw, fail_on='error')
        elif raw.startswith((b'GIF87a', b'GIF89a')):
            fmt = 'GIF'
            pixels = vips.Image.gifload_buffer(raw, fail_on='error', n=1)
        elif raw.startswith(b'RIFF') and raw[8:12] == b'WEBP':
            fmt = 'WEBP'
            pixels = vips.Image.webpload_buffer(raw, fail_on='error', n=1)
        else:
            raise OSError('Unsupported image format.')
        if pixels.width * pixels.height > 16_000_000:
            raise ValueError('Image exceeds decoding limit.')
        if pixels.format == 'ushort':
            pixels = pixels.cast('uchar', shift=True).copy(
                interpretation='srgb' if pixels.bands >= 3 else 'b-w')
        if pixels.interpretation == 'cmyk':
            pixels = pixels.colourspace('srgb')
        result = cls(pixels, fmt)
        # libvips reads the default PNG frame only. Do not let animated input
        # pass a single-frame check in native chapter imports.
        if fmt == 'PNG':
            offset = 8
            while offset + 12 <= len(raw):
                kind = raw[offset+4:offset+8]
                if kind == b'IDAT':
                    break
                if kind == b'acTL':
                    result.n_frames = max(2, int.from_bytes(raw[offset+8:offset+12], 'big'))
                    break
                offset += 12 + int.from_bytes(raw[offset:offset+4], 'big')
        return result

    @classmethod
    def new(cls, mode, size, colour):
        if isinstance(colour, str):
            colours = dict(white='ffffff', navy='000080', red='ff0000', blue='0000ff',
                           green='008000', maroon='800000')
            colour = bytes.fromhex(colours.get(colour, colour.lstrip('#')))
        data = bytes(colour) * (size[0] * size[1])
        return cls(vips.Image.new_from_memory(data, *size, len(mode), 'uchar').copy(interpretation='srgb'))

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()

    def close(self):
        self.pixels = None

    @property
    def width(self):
        return self.pixels.width

    @property
    def height(self):
        return self.pixels.height

    @property
    def size(self):
        return self.width, self.height

    @property
    def mode(self):
        return {1: 'L', 2: 'LA', 3: 'RGB', 4: 'RGBA'}[self.pixels.bands]

    def getbands(self):
        return tuple(self.mode)

    @codec
    def tobytes(self):
        return bytes(self.pixels.write_to_memory())

    @codec
    def load(self):
        self.pixels = self.pixels.copy_memory()

    @codec
    def getpixel(self, xy):
        values = tuple(map(int, self.pixels(*xy)))
        return values[0] if len(values) == 1 else values

    def getextrema(self):
        return self.pixels.min(), self.pixels.max()

    @codec
    def convert(self, mode):
        pixels = self.pixels
        if pixels.bands <= 2:
            pixels = pixels[0].bandjoin([pixels[0], pixels[0]])
            if self.pixels.bands == 2:
                pixels = pixels.bandjoin(self.pixels[1])
        if mode == 'RGBA' and pixels.bands == 3:
            pixels = pixels.bandjoin(255)
        elif mode == 'RGB':
            pixels = pixels.extract_band(0, n=3)
        elif mode == 'L':
            gray = (pixels[0]*0.299 + pixels[1]*0.587 + pixels[2]*0.114 + .5)
            return Image(gray.cast('uchar').copy(interpretation='b-w'))
        elif mode != 'RGBA':
            raise ValueError('Unsupported conversion.')
        return Image(pixels.copy(interpretation='srgb'))

    @codec
    def white_matte(self):
        rgba = self.convert('RGBA').pixels
        rgb = rgba.extract_band(0, n=3)
        return Image(((rgb * rgba[3] + (255 - rgba[3]) * 255 + 127) / 255).cast('uchar'))

    def crop(self, box):
        x, y, right, bottom = box
        return Image(self.pixels.crop(x, y, right-x, bottom-y))

    def rectangle(self, box, fill):
        x, y, right, bottom = box
        self.pixels = self.pixels.draw_rect(list(fill), x, y, right-x+1, bottom-y+1, fill=True)

    @codec
    def resize(self, size):
        alpha = 'A' in self.mode
        pixels = self.pixels.premultiply() if alpha else self.pixels
        pixels = pixels.resize(size[0]/self.width, vscale=size[1]/self.height, kernel='cubic')
        if alpha:
            pixels = pixels.unpremultiply().rint().cast('uchar')
        return Image(pixels)

    def thumbnail(self, bounds):
        ratio = min(1, bounds[0]/self.width, bounds[1]/self.height)
        if ratio < 1:
            self.pixels = self.resize(tuple(max(1, round(d*ratio)) for d in self.size)).pixels

    @codec
    def save(self, target, format=None, *, quality=75, subsampling=None, optimize=False,
             progressive=False, icc_profile=None):
        if format is None and Path(target).suffix.lower() in ('.jpg', '.jpeg'):
            format = 'JPEG'
        if format == 'JPEG':
            out = self.pixels.jpegsave_buffer(Q=quality, interlace=progressive,
                    optimize_coding=optimize, subsample_mode='off' if subsampling == 0 else 'on',
                    keep=vips.enums.ForeignKeep.ICC if icc_profile else 0)
        elif format == 'PNG':
            out = self.pixels.pngsave_buffer(keep=0)
        elif format == 'WEBP':
            out = self.pixels.webpsave_buffer(lossless=True, keep=0)
        else:
            raise ValueError('Unsupported output format.')
        if hasattr(target, 'write'):
            target.write(out)
        else:
            Path(target).write_bytes(out)
