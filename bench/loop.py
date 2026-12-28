def main():
    t=0; i=0
    while i<30000000:
        t=t+i%7; i=i+1
    print(t)
main()
