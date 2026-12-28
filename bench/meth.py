class Shape:
    def __init__(s,k): s.k=k
    def area(s,i): return s.k+i
class Sq(Shape):
    def area(s,i): return s.k*2+i
def main():
    s=0; a=Sq(3)
    for i in range(3000000): s+=a.area(i)
    print(s)
main()
