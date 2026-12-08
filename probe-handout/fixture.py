# fixture.py <out.png>: white 1400x900 RGB with three words, as fixture.swift.
import sys
from PIL import Image, ImageDraw, ImageFont

image = Image.new("RGB", (1400, 900), "white")
draw = ImageDraw.Draw(image)
font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 100)
draw.text((330, 380), "PELICAN", fill="black", font=font)
draw.text((120, 700), "TORNADO", fill="black", font=font)
draw.text((820, 700), "MEADOW", fill="black", font=font)
image.save(sys.argv[1])
