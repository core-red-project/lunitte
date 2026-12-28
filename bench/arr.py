def main():
    a=[1,2,3,4,5,6,7,8]; t=0
    for i in range(5000000): t+=a[i%8]
    print(t)
main()
