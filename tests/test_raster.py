"""Offline pixel and codec contracts, including malformed input."""
import importlib.util
from io import BytesIO
import unittest
from storiesonhand_web.raster import Image
from storiesonhand_web.comic_pages import rgb_page, jpeg_page
from storiesonhand_web.pgs_ocr import decode_bitmap


class RasterTests(unittest.TestCase):
    def test_stored_orientation_and_oversize(self):
        from storiesonhand_web.raster import vips
        with Image.new('RGB', (64, 32), 'red') as source:
            source.pixels.set_type(vips.GValue.gint_type, 'orientation', 6)
            raw = source.pixels.jpegsave_buffer()
            self.assertIn(b'Exif\0\0', raw)
            with Image.open(BytesIO(raw)) as page:
                self.assertEqual(page.size, (64, 32))
                self.assertNotIn(b'Exif\0\0', jpeg_page(page)[0])
        raw = vips.Image.black(4001, 4000).pngsave_buffer()
        with self.assertRaisesRegex(ValueError, 'decoding limit'):
            Image.open(BytesIO(raw))

    def test_profile_kept_for_pagination_but_stripped_for_reader(self):
        with Image.new('RGB', (64, 48), 'navy') as source:
            raw = source.pixels.pngsave_buffer(profile='srgb')
        with Image.open(BytesIO(raw)) as page:
            profile = page.info['icc_profile']
            self.assertTrue(profile)
            with Image.open(BytesIO(jpeg_page(page)[0])) as paginated:
                self.assertEqual(paginated.info['icc_profile'], profile)
            output = BytesIO()
            page.convert('RGBA').save(output, 'PNG')
            with Image.open(output) as cleaned:
                self.assertNotIn('icc_profile', cleaned.info)

    def test_grayscale_alpha_and_animation_detection(self):
        from storiesonhand_web.raster import vips
        gray = vips.Image.black(64, 48).new_from_image([15, 128]).copy(interpretation='b-w')
        with Image.open(BytesIO(gray.pngsave_buffer())) as page:
            self.assertEqual(page.mode, 'LA')
            self.assertEqual(page.convert('RGBA').getpixel((0, 0)), (15, 15, 15, 128))
            self.assertEqual(rgb_page(page).getpixel((0, 0)), (135, 135, 135))
        with Image.new('RGB', (64, 48), 'red') as first, Image.new('RGB', (64, 48), 'navy') as last:
            animation = first.pixels.join(last.pixels, 'vertical').webpsave_buffer(page_height=48, lossless=True)
            with Image.open(BytesIO(animation)) as page:
                self.assertEqual(page.n_frames, 2)
                self.assertEqual(page.convert('RGBA').getpixel((0, 0)), (255, 0, 0, 255))

    def test_dependency_boundary(self):
        self.assertIsNone(importlib.util.find_spec('PIL'))

    def test_transparent_colour_and_white_matte(self):
        for fmt in ('PNG', 'WEBP'):
            with self.subTest(fmt=fmt):
                stream = BytesIO()
                with Image.new('RGBA', (64, 32), (255, 0, 0, 128)) as image:
                    image.save(stream, fmt)
                with Image.open(stream) as decoded:
                    self.assertEqual(decoded.format, fmt)
                    self.assertEqual(decoded.getpixel((0, 0)), (255, 0, 0, 128))
                    self.assertEqual(rgb_page(decoded).getpixel((1, 1)), (255, 127, 127))
                    decoded.thumbnail((16, 20))
                    self.assertEqual(decoded.size, (16, 8))

    def test_gif_reader_and_bad_inputs(self):
        data = bytes.fromhex('47494638396101000100800000ff00000000002c00000000010001000002024401003b')
        with Image.open(BytesIO(data)) as frame:
            self.assertEqual(frame.format, 'GIF')
            self.assertEqual(frame.convert('RGB').getpixel((0, 0)), (255, 0, 0))
        for bad in (b'', b'<svg/>', b'%PDF', b'\xff\xd8\xff'):
            with self.assertRaises(OSError):
                Image.open(BytesIO(bad)).load()

    def test_jpeg_quality_and_metadata_boundary(self):
        with Image.new('RGB', (64, 48), (20, 40, 60)) as image:
            encoded, metrics = jpeg_page(image)
            self.assertGreaterEqual(metrics['psnrDb'], 40)
            self.assertLessEqual(metrics['meanError'], 2)
            self.assertIn(b'\xff\xc2', encoded)  # progressive SOF
            self.assertNotIn(b'Exif\x00\x00', encoded)
            with self.assertRaises(OSError):
                Image.open(BytesIO(encoded[:-30])).load()

    def test_pgs_transparency_crop_scale_and_border(self):
        for height, scale in ((1, 2), (49, 2), (50, 1)):
            data = b'\x02\x01\x01\x02\0\0' * height
            raw = decode_bitmap(4, height, data, {1: 73, 2: 255})
            with Image.open(BytesIO(raw)) as cue:
                self.assertEqual(cue.mode, 'L')
                self.assertEqual(cue.size, (24 + 2 * scale, 24 + height * scale))
                row = b'\xff' * 12 + b'I' * (2 * scale) + b'\xff' * 12
                margin = b'\xff' * (12 * cue.width)
                self.assertEqual(cue.tobytes(), margin + row * (height * scale) + margin)
        with self.assertRaisesRegex(ValueError, 'no readable'):
            decode_bitmap(1, 1, b'\x01', {1: 255})
