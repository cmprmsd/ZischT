import math, sys
from PIL import Image, ImageDraw
S=4; N=512*S
def canvas():
    im=Image.new("RGBA",(N,N),(0,0,0,0)); d=ImageDraw.Draw(im)
    d.rounded_rectangle([16*S,16*S,496*S,496*S],radius=112*S,fill="#14161F"); return im
def layer(): return Image.new("RGBA",(N,N),(0,0,0,0))
def col(h,a=1.0):
    h=h.lstrip('#'); return (int(h[0:2],16),int(h[2:4],16),int(h[4:6],16),int(255*a))
def poly(im,pts,c,a=1.0,skew=None):
    if skew: pts=[(x+skew[0]-math.tan(math.radians(skew[1]))*y,y) for x,y in pts]
    l=layer(); ImageDraw.Draw(l).polygon([(x*S,y*S) for x,y in pts],fill=col(c,a)); im.alpha_composite(l)
def bar(im,x,y,w,h,c,a=1.0):
    l=layer(); ImageDraw.Draw(l).rounded_rectangle([x*S,y*S,(x+w)*S,(y+h)*S],radius=h*S/2,fill=col(c,a)); im.alpha_composite(l)
def stroke(im,pts,w,c,a=1.0):
    l=layer(); d=ImageDraw.Draw(l); P=[(x*S,y*S) for x,y in pts]
    d.line(P,fill=col(c,a),width=int(w*S),joint="curve")
    for x,y in P: d.ellipse([x-w*S/2,y-w*S/2,x+w*S/2,y+w*S/2],fill=col(c,a))
    im.alpha_composite(l)
def a():
    im=canvas(); c="#FFB52E"
    poly(im,[(150,128),(392,128),(392,180),(226,332),(372,332),(372,384),(120,384),(120,332),(286,180),(150,180)],c)
    bar(im,70,204,160,20,c,.55); bar(im,112,246,78,20,c,.55); bar(im,50,288,92,20,c,.55); return im
def b():
    im=canvas(); c="#4DE1C1"
    stroke(im,[(318,150),(424,256),(318,362)],46,c)
    stroke(im,[(76,256),(330,256)],26,c); stroke(im,[(150,192),(262,192)],26,c,.6); stroke(im,[(112,320),(262,320)],26,c,.6); return im
def c():
    im=canvas(); sk=(40,10)
    poly(im,[(110,136),(424,136),(424,188),(388,188),(388,380),(336,380),(336,188),(304,188),(184,328),(300,328),(300,380),(110,380),(110,328),(236,188),(110,188)],"#F2F4F8",skew=sk)
    poly(im,[(336,188),(388,188),(388,380),(336,380)],"#FF4D8D",skew=sk); return im
out={}
for n,f in (("a-streak-z",a),("b-prompt-whoosh",b),("c-zt-ligature",c)):
    im=f().resize((512,512),Image.LANCZOS); im.save(n+".png"); out[n]=im
def sheet(size,name,bg):
    W=Image.new("RGBA",(size*3+40*4,size+80),bg)
    for i,im in enumerate(out.values()): 
        t=im.resize((size,size),Image.LANCZOS); W.alpha_composite(t,(40+i*(size+40),40))
    W.convert("RGB").save(name)
sheet(256,"sheet.png",(236,236,236,255)); sheet(256,"sheet-dark.png",(30,30,30,255))
W=Image.new("RGBA",(3*(48+24)+24,96),(236,236,236,255))
for i,im in enumerate(out.values()): W.alpha_composite(im.resize((48,48),Image.LANCZOS),(24+i*72,24))
W=W.resize((W.width*2,W.height*2),Image.NEAREST); W.convert("RGB").save("sheet48.png")
