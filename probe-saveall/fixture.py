# fixture.py <out.png>: white 1400x900 RGB with three words.
import sys
from PIL import Image, ImageDraw, ImageFont

image = Image.new("RGB", (1400, 900), "white")
draw = ImageDraw.Draw(image)
font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 110)
draw.text((330, 380), "PELICAN", font=font, fill="black")
draw.text((120, 700), "TORNADO", font=font, fill="black")
draw.text((820, 700), "MEADOW", font=font, fill="black")
image.save(sys.argv[1])
