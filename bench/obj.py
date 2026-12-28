class P:
    def __init__(s,x): s.x=x
    def get(s): return s.x
def main():
    t=0
    for i in range(5000000): t+=P(i).get()
    print(t)
main()
